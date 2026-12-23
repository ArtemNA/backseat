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
//!
//! 0.4.0: with a member of 0.4 or later the link is the pair's one connection (`crate::link`):
//! the same data channels, keepalive, punching and remaking, but its webrtcbin also has every
//! media transceiver from the start, and its messages are "m/<kind>" (the same kinds). Which
//! one: "m/v" (our version) goes to each member first; one that answers it gets the one
//! connection, one that does not within `link::DECIDE_AFTER` (an older version) the old link,
//! and its "t/" messages that came meanwhile are handled then.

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
    /// The pair's one connection (`crate::link`), with its media ways in.
    media: Option<crate::link::Media>,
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
    /// Its media may go: the other side proved who it is on this link (`proofed`), or it is a
    /// 0.4 one (`seen`); read by the media (`link::Peer::proven`).
    proven: Arc<AtomicBool>,
    /// The other side proved who it is on this link (`proven`).
    proofed: AtomicBool,
    /// Still the link with its member: cleared as it closes, so its chat frames still queued
    /// are dropped, never handled as the next link's (round 5 of the review).
    alive: Arc<AtomicBool>,
    /// Tests only: the relay the media of this link goes through (`crate::netsim`).
    relay: Option<Arc<crate::netsim::LossRelay>>,
}

impl Link {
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
/// STREAMER_DEBUG_LINK_STOP_BLOCKING: waited for as long as it takes (the spoiled variant, tests).
fn stop_pipeline(p: &gst::Pipeline) {
    stop_pipelines(std::slice::from_ref(p));
}

/// `stop_pipeline` for several at once: all stop side by side, waited for at most STOP_WAIT
/// in all (one after another, leaving a room with N members waited up to N x 3 s).
/// STREAMER_DEBUG_LINK_STOP_SERIAL: one after another, as before (the spoiled variant).
fn stop_pipelines(ps: &[gst::Pipeline]) {
    if std::env::var_os("STREAMER_DEBUG_LINK_STOP_BLOCKING").is_some() {
        for p in ps {
            let _ = p.set_state(gst::State::Null);
        }
        return;
    }
    if ps.len() > 1 && std::env::var_os("STREAMER_DEBUG_LINK_STOP_SERIAL").is_some() {
        for p in ps {
            stop_pipeline(p);
        }
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let mut waiting = std::collections::BTreeSet::new();
    for (i, p) in ps.iter().enumerate() {
        let (q, tx) = (p.clone(), tx.clone());
        let spawned = std::thread::Builder::new().name("link-stop".into()).spawn(move || {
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
/// A clock ping or pong on the chat channel (`CLOCK_PING`, `CLOCK_PONG`), handled apart from the
/// chat: returns what to send back on the same channel, if anything.
type OnClock = Arc<dyn Fn(PeerId, &str) -> Option<String> + Send + Sync>;

/// Clock sync for a watched stream's latency over the pair's own link, beside the signaling
/// server's (whose round trip was ~400 ms: the offset's error is up to half of it). Plain text,
/// no chat frame: earlier versions' chat drops what it cannot parse.
pub const CLOCK_PING: &str = "clk? ";
pub const CLOCK_PONG: &str = "clk! ";

/// A data channel message's most bytes (128 KB and more are dropped without a word: zond
/// 2026-11-28).
pub const MAX_DATA: usize = 64 * 1024;

/// What we know of a member's version (`crate::link`).
enum Kind {
    /// Asked ("m/v"), no answer yet: their "t/" messages wait here; `hello`: ours waits too.
    Unknown { since: Instant, queued: Vec<(String, String)>, hello: bool },
    /// An older version: the old chat link ("t/").
    Legacy,
    /// 0.4 or later: the one connection ("m/").
    Unified,
}

/// Adds a prefix to each kind sent ("t/", "m/").
struct Prefixed {
    inner: Arc<dyn Outbox>,
    tag: &'static str,
}

impl Outbox for Prefixed {
    fn send(&self, kind: &str, payload: &str) {
        self.inner.send(&format!("{}{kind}", self.tag), payload);
    }
}

pub struct ChatLinks {
    me: PeerId,
    ice: IceConfig,
    /// The outbox to a member, as it is ("t/" or "m/" is added here).
    out: Box<dyn Fn(PeerId) -> Arc<dyn Outbox> + Send + Sync>,
    /// Each member's version, as far as known.
    kinds: Mutex<HashMap<PeerId, Kind>>,
    /// When we last told a member our version ("m/v").
    told: Mutex<HashMap<PeerId, Instant>>,
    /// The one connection's media with each member that has it (`crate::link::Peer`).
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
    /// What each member said in its chat hello (`seen`): true for a 0.5 one (or one seen with a
    /// 0.5 link before): its media only over the link it proves itself on.
    modes: Mutex<HashMap<PeerId, bool>>,
    me_weak: std::sync::OnceLock<Weak<ChatLinks>>,
    /// Links with a member in a row that did not open (reset when one was up): `retry_wait`.
    tries: Mutex<HashMap<PeerId, u32>>,
    /// When the link with a member was last seen open (each keepalive round): `recently_up`.
    last_up: Mutex<HashMap<PeerId, Instant>>,
    /// Members whose link `reconnect` is making anew (between taking the old one out and
    /// putting the new one in): their "hi" makes no link of its own meanwhile.
    remaking: Mutex<std::collections::HashSet<PeerId>>,
    /// Members whose last open link went through a punched hole: when it breaks, a hole is
    /// punched at once (no direct try first), and a new link's direct try gets
    /// HOLE_PAIR_DIRECT_WITHIN.
    needs_hole: Mutex<std::collections::HashSet<PeerId>>,
    /// Members whose link `add` is making now, out of the `links` lock (a webrtcbin made,
    /// set to Playing, its offer asked for): sending, the keepalives and the other members'
    /// links wait for none of it. What needs that member's link (its messages, `remove`, a
    /// second `add`) waits for it here instead (`wait_made`), as it waited for the lock.
    making: Mutex<std::collections::HashSet<PeerId>>,
    made: std::sync::Condvar,
}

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
        let c = Arc::new(Self { me, ice, out: Box::new(out), puncher, links: Mutex::default(), kinds: Mutex::default(), told: Mutex::default(), peers: Mutex::default(), pinned: Mutex::default(), on_text: Arc::default(), on_link: Arc::default(), on_data: Arc::default(), on_clock: Arc::default(), stopped: AtomicBool::new(false), need_proof: AtomicBool::new(false), modes: Mutex::default(), me_weak: Default::default(), tries: Mutex::default(), last_up: Mutex::default(), remaking: Mutex::default(), needs_hole: Mutex::default(), making: Mutex::default(), made: std::sync::Condvar::new() });
        let _ = c.me_weak.set(Arc::downgrade(&c));
        // The other side started punching for our link (its failure came first): join in. Also
        // for an open link on a punched hole that went quiet (its break, seen there first: it
        // punches at once, `failed`), not only for one that never opened.
        let weak = Arc::downgrade(&c);
        c.puncher.on_info("chat", move |id, _| {
            let Some(c) = weak.upgrade() else { return };
            c.wait_made(id);
            let found = c.links.lock().unwrap().get(&id).and_then(|l| {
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
                c.failed(id, w, open);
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
    /// None: DTLS not up yet, or their certificate not the one they named (`ice::dtls_ok`).
    /// STREAMER_DEBUG_NO_LINK_BINDING: none, as before.
    pub fn binding(&self, id: PeerId) -> Option<String> {
        if std::env::var_os("STREAMER_DEBUG_NO_LINK_BINDING").is_some() {
            return None;
        }
        // As checked once the link came up (`ice::check_dtls`, on its own thread), never read
        // from webrtcbin here; the chat's frames wait for it on their own thread (`attach`).
        self.links.lock().unwrap().get(&id).and_then(|l| l.bind.lock().unwrap().clone())
    }

    /// From now on each new link's media waits until its other side proved who it is there
    /// (`proven`, told by the chat): a chat that checks proofs calls this before links open.
    pub fn require_proof(&self) {
        self.need_proof.store(true, Ordering::SeqCst);
        // Links made before (no chat yet to prove anything on them) wait too (round 5).
        let modes = self.modes.lock().unwrap().clone();
        for (id, l) in self.links.lock().unwrap().iter() {
            l.proven.store(modes.get(id) == Some(&false) || l.proofed.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    }

    /// What the member with `id` said in its chat hello: `strict` for a 0.5 one (or one seen with
    /// a 0.5 link before).
    pub fn seen(&self, id: PeerId, strict: bool) {
        // Only ever stricter: a later hello or version cannot loosen it (a server could send one
        // in someone's name, round 6 of the review).
        let now = {
            let mut m = self.modes.lock().unwrap();
            let e = m.entry(id).or_insert(strict);
            *e |= strict;
            *e
        };
        // A 0.4 one's media goes without proofs (as before); a strict one's waits for its proof.
        if let Some(l) = self.links.lock().unwrap().get(&id) {
            l.proven.store(!now || l.proofed.load(Ordering::SeqCst), Ordering::SeqCst);
        }
    }

    /// The member with `id` proved a key that is not the one known for its name (held until
    /// the user trusts it): strict, and its media waits (round 7 of the review: one taken for a
    /// 0.4 one went on).
    pub fn hold(&self, id: PeerId) {
        self.seen(id, true);
    }

    /// A trusted 0.4 member proved itself on the link `on` (or the user trusted a held one):
    /// its media goes the 0.4 way, on that link only, checked and set in one step (rounds 9 and
    /// 12 of the review).
    pub fn loosen_on(&self, id: PeerId, on: &LinkToken) {
        let links = self.links.lock().unwrap();
        let Some(l) = links.get(&id).filter(|l| Arc::ptr_eq(&l.alive, &on.0) && l.alive.load(Ordering::SeqCst)) else { return };
        self.modes.lock().unwrap().insert(id, false);
        l.proofed.store(true, Ordering::SeqCst);
        l.proven.store(true, Ordering::SeqCst);
    }

    /// The member with `id` left: what it said goes with it (an id the server gives again later
    /// is someone new).
    pub fn forget_mode(&self, id: PeerId) {
        self.modes.lock().unwrap().remove(&id);
    }

    /// Whether the member with `id` takes media only over the pair's proven link (Some(true): a
    /// 0.5 one), any way as before (Some(false): 0.4), or not known yet (no chat hello). Without a
    /// chat that asks for proofs: any way (round 5 of the review, the user's call).
    pub fn strict(&self, id: PeerId) -> Option<bool> {
        if !self.need_proof.load(Ordering::SeqCst) || std::env::var_os("STREAMER_DEBUG_MEDIA_UNPROVEN").is_some() {
            return Some(false);
        }
        self.modes.lock().unwrap().get(&id).copied()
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
                l.proofed.store(true, Ordering::SeqCst);
                if !l.proven.swap(true, Ordering::SeqCst) {
                    eprintln!("chat: {id} proved itself on its link; media may go");
                }
            }
            None => eprintln!("chat: {id}'s proof came on a link that is gone; its media waits for the next"),
        }
    }

    /// What the members left in the room are: the others' modes go (one that left while we
    /// were away from the server, its id someone else's next: round 11 of the review).
    pub fn keep_modes(&self, here: &[PeerId]) {
        self.modes.lock().unwrap().retain(|id, _| here.contains(id));
    }

    /// Someone is in between on the link with `id` (its proof names other certificates): it is
    /// made anew (on a thread of its own).
    pub fn in_between(&self, id: PeerId) {
        let w = self.links.lock().unwrap().get(&id).map(|l| l.webrtc.clone());
        if let Some(w) = w {
            // As a failed try (longer waits each time), not as a link that was up (at once):
            // someone in between who stays would have it made anew again and again (round 5).
            eprintln!("chat: someone is in between on the link with {id}; it is made anew");
            self.failed(id, w, false);
        }
    }

    /// Links opening (their chat channel) and closing.
    pub fn on_link(&self, f: impl Fn(PeerId, bool) + Send + Sync + 'static) {
        *self.on_link.lock().unwrap() = Some(Arc::new(f));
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

    /// The outbox for the link's messages with `id`: "m/" for the one connection, else "t/".
    fn out(&self, id: PeerId) -> Arc<dyn Outbox> {
        let tag = if self.unified(id) { "m/" } else { "t/" };
        Arc::new(Prefixed { inner: (self.out)(id), tag })
    }

    /// Whether the link with `id` is the one connection.
    /// Whether `id`'s version is known (old or new), so `peer` says for good whether there is
    /// a one connection with them.
    pub fn settled(&self, id: PeerId) -> bool {
        matches!(self.kinds.lock().unwrap().get(&id), Some(Kind::Legacy | Kind::Unified))
    }

    fn unified(&self, id: PeerId) -> bool {
        !crate::link::off() && matches!(self.kinds.lock().unwrap().get(&id), Some(Kind::Unified))
    }

    /// Tells `id` our version ("m/v"); `again`: only if not told in the last `DECIDE_AFTER`.
    fn tell_version(&self, id: PeerId, again: bool) {
        {
            let mut told = self.told.lock().unwrap();
            if again && told.get(&id).is_some_and(|t| t.elapsed() < crate::link::DECIDE_AFTER) {
                return;
            }
            told.insert(id, Instant::now());
        }
        Prefixed { inner: (self.out)(id), tag: "m/" }.send("v", crate::link::version());
    }

    /// Tells `id` we have chat (they connect with us; see the module's comment). To a member
    /// whose version is not known yet: our version first, the rest once theirs is known.
    pub fn hello(&self, id: PeerId) {
        if id == self.me || self.stopped.load(Ordering::SeqCst) {
            return;
        }
        if crate::link::off() {
            self.out(id).send("hi", "");
            return;
        }
        let ask = {
            let mut kinds = self.kinds.lock().unwrap();
            match kinds.get_mut(&id) {
                Some(Kind::Unknown { hello, .. }) => {
                    *hello = true;
                    false
                }
                Some(_) => false,
                None => {
                    kinds.insert(id, Kind::Unknown { since: Instant::now(), queued: vec![], hello: true });
                    true
                }
            }
        };
        if ask {
            self.tell_version(id, false);
        } else if !matches!(self.kinds.lock().unwrap().get(&id), Some(Kind::Unknown { .. })) {
            self.out(id).send("hi", "");
        }
    }

    /// `id` is gone from the room: its link closes and what we knew of it goes.
    pub fn gone(&self, id: PeerId) {
        // What it said goes too, on every way out (a reconnect's list without it kept a 0.4
        // one's mode for whoever the server gave the id to next: round 10 of the review).
        self.forget_mode(id);
        self.remove(id);
        // Again: a frame meanwhile (its link stopping) may have said one.
        self.forget_mode(id);
        self.kinds.lock().unwrap().remove(&id);
        self.told.lock().unwrap().remove(&id);
        self.peers.lock().unwrap().remove(&id);
    }

    /// The media of the one connection with `id`: None for a member without it (an older
    /// version, or not known yet). Kept while they are in the room, across the connection
    /// being made anew.
    pub fn peer(&self, id: PeerId) -> Option<Arc<crate::link::Peer>> {
        if !self.unified(id) {
            return None;
        }
        Some(self.peers.lock().unwrap().entry(id).or_default().clone())
    }

    /// Members whose version did not come in time: the old link with them, and their "t/"
    /// messages that waited.
    fn decide_late(&self) {
        // Tests only (the O5 gate's spoil): an older version is never taken as one.
        if std::env::var_os("STREAMER_DEBUG_NO_LEGACY").is_some() {
            return;
        }
        let late: Vec<(PeerId, Vec<(String, String)>, bool)> = {
            let mut kinds = self.kinds.lock().unwrap();
            let ids: Vec<PeerId> = kinds.iter().filter(|(_, k)| matches!(k, Kind::Unknown { since, .. } if since.elapsed() >= crate::link::DECIDE_AFTER)).map(|(id, _)| *id).collect();
            ids.into_iter()
                .filter_map(|id| match kinds.insert(id, Kind::Legacy) {
                    Some(Kind::Unknown { queued, hello, .. }) => Some((id, queued, hello)),
                    _ => None,
                })
                .collect()
        };
        for (id, queued, hello) in late {
            eprintln!("chat: {id} did not tell its version in {} s: an older version, the old chat link", crate::link::DECIDE_AFTER.as_secs());
            // Says nothing of its media: only its chat hello does (a server could keep a 0.5
            // one's version back: round 7 of the review, the user's call). Tests only:
            // STREAMER_DEBUG_OLD_BY_SIGNALING: taken for a 0.4 one (tools have no chat).
            if old_by_signaling() {
                self.seen(id, false);
            }
            if hello {
                self.out(id).send("hi", "");
            }
            for (kind, payload) in queued {
                self.handle(id, &kind, &payload);
            }
        }
    }

    /// One "m/" message from `from`: its version ("v"), or the one connection's own (the same
    /// kinds as "t/").
    pub fn on_unified_message(&self, from: PeerId, kind: &str, payload: &str) {
        if self.stopped.load(Ordering::SeqCst) || from == self.me || crate::link::off() {
            return;
        }
        let was = {
            let mut kinds = self.kinds.lock().unwrap();
            let was = match kinds.get(&from) {
                Some(Kind::Unified) => 2,
                Some(Kind::Legacy) => 1,
                _ => 0,
            };
            kinds.insert(from, Kind::Unified);
            was
        };
        // Its version: 2 or more (0.5) makes it strict. A lower one loosens nothing: only its
        // chat hello can (a server could say 1 in a 0.5 one's name: round 7 of the review, the
        // user's call). Tests only: STREAMER_DEBUG_OLD_BY_SIGNALING: 1 lets its media go (tools).
        if kind == "v" {
            let digits: String = payload.trim().chars().take_while(|c| c.is_ascii_digit()).take(9).collect();
            let v: u32 = digits.parse().unwrap_or(0);
            if v >= 2 {
                self.seen(from, true);
            } else if old_by_signaling() {
                self.seen(from, false);
            }
        }
        if was != 2 {
            eprintln!("chat: {from} has the one connection (version {})", if kind == "v" { payload } else { "?" });
            if was == 1 {
                // Taken for an older version before (its answer came late): the old link goes.
                self.remove(from);
            }
            if !self.told.lock().unwrap().contains_key(&from) {
                self.tell_version(from, false);
            }
            self.out(from).send("hi", "");
        }
        if kind != "v" {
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
        self.decide_late();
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
                up.push((*id, l.hole.is_some()));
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
            self.failed(id, w, true);
        }
        // A link that opened starts the count of failed tries over (it was reset only when a
        // link broke after being up: one that came back later waited up to 5 minutes, review
        // 2026-12-02).
        if !up.is_empty() {
            let (mut t, mut u, mut h) = (self.tries.lock().unwrap(), self.last_up.lock().unwrap(), self.needs_hole.lock().unwrap());
            for (id, on_hole) in up {
                t.remove(&id);
                u.insert(id, Instant::now());
                if on_hole {
                    h.insert(id);
                } else {
                    h.remove(&id);
                }
            }
        }
        for (id, w) in dead {
            eprintln!("chat: nothing heard from {id} for {} s; the link is broken", DEAD_AFTER.as_secs());
            self.failed(id, w, true);
        }
    }

    /// One "t/" message from `from` (the old link): handled now for an older version, kept
    /// until its version is known, dropped for one with the one connection (which is told our
    /// version again: it took us for an older one).
    pub fn on_message(&self, from: PeerId, kind: &str, payload: &str) {
        if self.stopped.load(Ordering::SeqCst) || from == self.me {
            return;
        }
        if crate::link::off() {
            self.handle(from, kind, payload);
            return;
        }
        let (now, ask, unified) = {
            let mut kinds = self.kinds.lock().unwrap();
            match kinds.get_mut(&from) {
                Some(Kind::Legacy) => (true, false, false),
                Some(Kind::Unified) => (false, false, true),
                Some(Kind::Unknown { queued, .. }) => {
                    queued.push((kind.to_string(), payload.to_string()));
                    (false, false, false)
                }
                None => {
                    kinds.insert(from, Kind::Unknown { since: Instant::now(), queued: vec![(kind.to_string(), payload.to_string())], hello: false });
                    (false, true, false)
                }
            }
        };
        if now {
            self.handle(from, kind, payload);
        } else if ask {
            self.tell_version(from, false);
        } else if unified {
            self.tell_version(from, true);
        }
    }

    /// One message of the link with `from` ("t/" or "m/" taken off).
    fn handle(&self, from: PeerId, kind: &str, payload: &str) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        // A link with them being made: its answer, candidates or "hi" are for it.
        self.wait_made(from);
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
                            // A pair that needs a hole: a new hole, not a direct try (it fails, and
                            // it cut off the punch the other side had started, 2026-12-23).
                            let l = self.links.lock().unwrap().get(&from).map(|l| (l.webrtc.clone(), l.was_open.load(Ordering::SeqCst)));
                            match l {
                                Some((w, was_up)) if self.hole_only(from) => self.failed(from, w, was_up),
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
                    _ => {}
                }
            }
            "bye" => self.remove(from),
            "offer" => {
                // An offer before their "hi" was handled here: answer it on a new link.
                if !self.links.lock().unwrap().contains_key(&from) {
                    self.connect(from);
                }
                let Some((w, hole, media)) = self.links.lock().unwrap().get(&from).map(|l| (l.webrtc.clone(), l.hole, l.media.clone())) else { return };
                let Ok(sdp) = gst_sdp::SDPMessage::parse_buffer(payload.as_bytes()) else { return };
                if let Some(media) = media {
                    // The one connection: each transceiver of the offer gets its way in before
                    // the answer (`link::Media::answer`), off this thread (it waits on webrtcbin).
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
                        out.send("answer", &crate::ice::sdp_out(text));
                    });
                    return;
                }
                w.emit_by_name::<()>("set-remote-description", &[&WebRTCSessionDescription::new(WebRTCSDPType::Offer, sdp), &None::<gst::Promise>]);
                crate::ice::add_pinned(&w, hole);
                let (w2, out) = (w.clone(), self.out(from));
                let promise = gst::Promise::with_change_func(move |reply| {
                    let Ok(Some(reply)) = reply else { return };
                    let Ok(answer) = reply.get::<WebRTCSessionDescription>("answer") else { return };
                    w2.emit_by_name::<()>("set-local-description", &[&answer, &None::<gst::Promise>]);
                    let text = answer.sdp().as_text().unwrap_or_default();
                    eprintln!("link: answer to {from}: {}", crate::link::mlines(&text));
                    out.send("answer", &crate::ice::sdp_out(text));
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
    /// STREAMER_DEBUG_CHAT_ADD_UNDER_LOCK: made under the lock, as before (the spoiled variant).
    fn add(&self, id: PeerId) -> Result<(), String> {
        if std::env::var_os("STREAMER_DEBUG_CHAT_ADD_UNDER_LOCK").is_some() {
            let mut links = self.links.lock().unwrap();
            if self.stopped.load(Ordering::SeqCst) || links.contains_key(&id) {
                return Ok(());
            }
            let (link, early) = self.build(id)?;
            let w = link.webrtc.clone();
            links.insert(id, link);
            drop(links);
            self.made_now(id, w, early);
            return Ok(());
        }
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
        let built = self.build(id);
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
        eprintln!("chat: connecting with {id} ({}{})", if offerer { "offering" } else { "answering" }, if self.unified(id) { ", the one connection" } else { "" });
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
    /// whether the pair's first link punches early.
    fn build(&self, id: PeerId) -> Result<(Link, bool), String> {
        let offerer = self.me < id;
        let unified = self.unified(id);
        let pipeline = gst::Pipeline::with_name(&format!("{}-{id}", if unified { "link" } else { "chat" }));
        let webrtc = gst::ElementFactory::make("webrtcbin").build().map_err(|e| format!("webrtcbin: {e}"))?;
        crate::netsim::dark_all(&webrtc);
        webrtc.set_property_from_str("bundle-policy", "max-bundle");
        let mut ice = self.ice.clone();
        // A hole is good for a moment only (the NAT drops it when nothing uses it).
        ice.pinned = self.pinned.lock().unwrap().remove(&id).filter(|(_, at)| at.elapsed() < Duration::from_secs(15)).map(|(p, _)| p);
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
                    c.failed(id, w, true);
                }
            });
        }
        // The one connection: every media transceiver now, fed later (`crate::link`).
        let media = if unified {
            let m = crate::link::Media::new(&pipeline, &webrtc)?;
            if offerer {
                m.offer(&webrtc)?;
            }
            let peer = self.peers.lock().unwrap().entry(id).or_default().clone();
            peer.receive(&pipeline, &webrtc, id);
            crate::fec::watch_video_fec(&webrtc);
            crate::diag::watch_jitterbuffers(&webrtc, format!("link {id}"));
            // Tests only: STREAMER_DEBUG_VOICE_SEND_LOSS=<pct>: that share of the voice we send
            // is lost (its payload types only: plain, RED, ULPFEC).
            if let Some(pct) = std::env::var("STREAMER_DEBUG_VOICE_SEND_LOSS").ok().and_then(|v| v.parse::<f64>().ok()) {
                crate::netsim::drop_sent_of(&webrtc, pct, Some(&[111, 97, 99]));
            }
            Some((m, peer))
        } else {
            None
        };
        let (media, peer) = media.unzip();
        let relay = if unified { crate::netsim::link_relay_new() } else { None };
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
            proven: Arc::new(AtomicBool::new(!self.need_proof.load(Ordering::SeqCst) || self.modes.lock().unwrap().get(&id) == Some(&false))),
            proofed: AtomicBool::new(false),
            alive: Arc::new(AtomicBool::new(true)),
            relay: relay.clone(),
        };
        let out = self.out(id);
        let send_candidates = std::env::var_os("STREAMER_DEBUG_ICE_NO_CANDIDATES").is_none();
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
            let full = std::env::var("STREAMER_DEBUG_ICE_TIMEOUT_SECS").ok().and_then(|v| v.parse().ok()).map(Duration::from_secs).unwrap_or(OPEN_WITHIN);
            // A direct try with a member whose last link needed a hole: short (it fails anyway).
            // Not with a TURN server: a relayed path may take longer than that to open.
            let hole_pair = ice.pinned.is_none() && ice.turn.is_none() && hole_first() && self.needs_hole.lock().unwrap().contains(&id);
            let wait = if hole_pair { full.min(HOLE_PAIR_DIRECT_WITHIN) } else { full };
            if hole_pair {
                eprintln!("chat: the last link with {id} needed a punched hole; this direct try gets {} s", wait.as_secs());
            }
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                if let (false, Some(c), Some(w)) = (was_open.load(Ordering::SeqCst), me.upgrade(), this.upgrade()) {
                    eprintln!("chat: the link with {id} did not open in {} s", wait.as_secs());
                    c.failed(id, w, false);
                }
            });
        }
        let hooks = Hooks { id, chat: link.chat.clone(), files: link.files.clone(), heard: link.heard.clone(), was_open: link.was_open.clone(), on_text: self.on_text.clone(), on_link: self.on_link.clone(), on_data: self.on_data.clone(), on_clock: self.on_clock.clone(), bind: link.bind.clone(), alive: link.alive.clone() };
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
        if let (Some(p), Some(m)) = (&peer, &link.media) {
            p.attach(&webrtc, m, link.hole.is_some(), link.proven.clone());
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
                if std::env::var_os("STREAMER_DEBUG_LINK_SDP").is_some() {
                    for l in text.lines().filter(|l| l.starts_with("m=") || l.starts_with("a=rtpmap") || l.starts_with("a=fmtp")) {
                        eprintln!("link sdp: {l}");
                    }
                }
                out.send("offer", &crate::ice::sdp_out(text));
            });
            webrtc.emit_by_name::<()>("create-offer", &[&None::<gst::Structure>, &promise]);
        }
        // The pair's first link in this run, the one connection: the NAT kinds are told at once
        // (`Puncher::punch_early`, about a second) and a hole is punched beside the direct try
        // only when one side keeps ports and the other changes them; other pairs keep the
        // direct try alone. Such a pair waited 20 s for its direct try at every start
        // (2026-12-04/05).
        let early = unified && link.hole.is_none() && early_on() && !self.last_up.lock().unwrap().contains_key(&id) && !self.needs_hole.lock().unwrap().contains(&id);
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
            // longer than 8 s, as the voice's and the stream's early punch.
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

    /// The link `w` with `id` failed: never came up (`was_up` false: a hole is punched first
    /// when the NATs need it) or broke. The offering side makes it anew; the other asks it
    /// to ("again"). Once per link; nothing for a link replaced meanwhile.
    fn failed(&self, id: PeerId, w: gst::Element, was_up: bool) {
        let Some(me) = self.me_weak.get().cloned() else { return };
        std::thread::spawn(move || {
            let Some(c) = me.upgrade() else { return };
            let found = c.links.lock().unwrap().get(&id).filter(|l| l.webrtc == w).map(|l| (l.handled.clone(), l.offerer, l.hole.is_some()));
            let Some((handled, offerer, on_hole)) = found else { return };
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
            // A link that was open lately (a call or a stream may be on it) is tried again at once,
            // each try bounded by OPEN_WITHIN: with the waits meant for links that never opened,
            // the pair came back up to ~45 s after its network did (O4 break gate), while 0.3.1's
            // stream came back at once.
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
            let punch = (!was_up || anew) && std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_none();
            if punch && c.hole_only(id) {
                drop(c);
                if !Self::punch_until_through(&me, id, &w, offerer) {
                    return;
                }
            } else if punch {
                // One chat punch a minute in the whole process (see CHAT_PUNCHED).
                // The one-a-minute rule is for background links; one lately open punches now
                // (and counts as the minute's punch).
                if recent {
                    *CHAT_PUNCHED.lock().unwrap() = Some(Instant::now());
                    drop(c);
                } else if std::env::var_os("STREAMER_DEBUG_CHAT_PUNCH_ANY").is_none() {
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
                while started.elapsed() < Duration::from_secs(30) {
                    std::thread::sleep(Duration::from_secs(4));
                    let Some(c) = me.upgrade() else { return };
                    if !current(&c) || c.stopped.load(Ordering::SeqCst) {
                        return;
                    }
                    c.out(id).send("hi", "again");
                }
                // Nothing came of it in 30 s (their signaling down, say): the link may be found
                // dead or stuck again and asked anew, not left as it is for good (it carries the
                // voice and the stream now; review 2026-12-03). The one connection only: the
                // old link with an older version asks once, as in 0.3.1 (review round 3).
                if let Some(c) = me.upgrade() {
                    if current(&c) && c.unified(id) {
                        handled.store(false, Ordering::SeqCst);
                    }
                }
            }
        });
    }

    /// Whether the pair with `id` comes up through a hole only (its last open link did): its
    /// tries are punches. The one connection only (an older version's link as before).
    fn hole_only(&self, id: PeerId) -> bool {
        !crate::punch::old_retry() && hole_first() && std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_none() && self.unified(id) && self.needs_hole.lock().unwrap().contains(&id)
    }

    /// The failed link `w` with `id`, of a pair that needs a hole: punches until both sides have
    /// one (the offering side then makes the link on it), with the puncher's pauses. No direct try
    /// in between: it cannot work for such a pair, and it replaced the link the other side was
    /// punching for (2026-12-23: 25 direct tries in 3 minutes, no punch). True: a direct try is
    /// due after all (no hole can be made between the two any more, or the offering side had no
    /// answer UNANSWERED_MAX times). False: a new link is made or on its way, or this is over.
    fn punch_until_through(me: &Weak<Self>, id: PeerId, w: &gst::Element, offerer: bool) -> bool {
        let on = || me.upgrade().filter(|c| !c.stopped.load(Ordering::SeqCst) && c.links.lock().unwrap().get(&id).is_some_and(|l| &l.webrtc == w));
        let step = Duration::from_millis(300);
        let mut unanswered = 0;
        let mut told = Duration::ZERO;
        loop {
            // The puncher's pause; and for a link not open lately one chat punch a minute in the
            // whole process (CHAT_PUNCHED), but for one the other side has started.
            loop {
                let Some(c) = on() else { return false };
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
                if told.is_zero() {
                    told = left;
                    eprintln!("chat: punching for {id} again in {} s", left.as_secs_f64().ceil());
                }
                drop(c);
                std::thread::sleep(left.min(step));
            }
            told = Duration::ZERO;
            let Some(c) = on() else { return false };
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
            let Some(c) = on() else { return false };
            match got {
                Punched::Hole(hole) => {
                    unanswered = 0;
                    c.pinned.lock().unwrap().insert(id, (hole, Instant::now()));
                    if !offerer {
                        puncher.send_done(id, "chat");
                    }
                    drop(c);
                    if offerer {
                        // Only on both holes: a link on ours alone fails.
                        if puncher.wait_done(id, "chat", started, Duration::from_secs(8)) {
                            if let Some(c) = on() {
                                c.reconnect(id);
                            }
                            return false;
                        }
                    } else {
                        // Their new link replaces this one.
                        let until = Instant::now() + Duration::from_secs(10);
                        while Instant::now() < until {
                            if on().is_none() {
                                return false;
                            }
                            std::thread::sleep(step);
                        }
                    }
                    let Some(c) = on() else { return false };
                    c.pinned.lock().unwrap().remove(&id);
                    eprintln!("chat: only our side has a hole with {id}; punching again");
                }
                Punched::Nothing => unanswered = 0,
                Punched::NoWay => {
                    c.needs_hole.lock().unwrap().remove(&id);
                    return true;
                }
                Punched::Unanswered => {
                    unanswered += 1;
                    if offerer && unanswered >= UNANSWERED_MAX {
                        return true;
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
    /// never, the old waits; the spoiled variant). Only the one connection: the old link with
    /// an older version carries chat alone (its voice and stream have their own connections),
    /// so it keeps 0.3.1's waits, no try after try for 300 s (user's decision 2026-12-03).
    /// STREAMER_DEBUG_LINK_RETRY_LEGACY_FAST: the old link too (the spoiled variant, tests).
    fn recently_up(&self, id: PeerId) -> bool {
        std::env::var_os("STREAMER_DEBUG_LINK_RETRY_BACKOFF").is_none()
            && (self.unified(id) || std::env::var_os("STREAMER_DEBUG_LINK_RETRY_LEGACY_FAST").is_some())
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
        let links: Vec<Link> = self.links.get_mut().unwrap().drain().map(|(_, l)| l).collect();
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
    on_link: Arc<Mutex<Option<OnLink>>>,
    on_data: Arc<Mutex<Option<OnData>>>,
    on_clock: Arc<Mutex<Option<OnClock>>>,
    /// The link's checked certificates (`Link::bind`).
    bind: Arc<Mutex<Option<String>>>,
    /// `Link::alive`.
    alive: Arc<AtomicBool>,
}

impl Hooks {
    fn opened(&self) {
        *self.heard.lock().unwrap() = Instant::now();
        if !self.was_open.swap(true, Ordering::SeqCst) {
            eprintln!("chat: link with {} open", self.id);
            // Not under the lock while it runs (a hook may take a while: round 10).
            let f = self.on_link.lock().unwrap().clone();
            if let Some(f) = f {
                f(self.id, true);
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
                {
                    let (bind, on_text, alive) = (self.bind.clone(), on_text.clone(), self.alive.clone());
                    let spawned = std::thread::Builder::new().name(format!("chat-in-{id}")).spawn(move || {
                        let since = Instant::now();
                        let mut ready = false;
                        for t in rx {
                            // A closed link's frames are not the next link's.
                            if !alive.load(Ordering::SeqCst) {
                                continue;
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
                        if t.starts_with(CLOCK_PING) || t.starts_with(CLOCK_PONG) {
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

/// Tests only: a member's signaling (version 1, or none) says it is a 0.4 one, as in round 6
/// (tools such as host.exe have no chat to say so).
fn old_by_signaling() -> bool {
    std::env::var_os("STREAMER_DEBUG_OLD_BY_SIGNALING").is_some()
}

/// Which link a chat frame being handled came on (`current_link`).
#[derive(Clone)]
pub struct LinkToken(Arc<AtomicBool>);

thread_local! {
    static CURRENT: std::cell::RefCell<Option<LinkToken>> = const { std::cell::RefCell::new(None) };
}

/// The link the chat frame now being handled came on (on its `chat-in` thread; None elsewhere):
/// what a proof proves is that link's (`ChatLinks::proven_on`).
pub fn current_link() -> Option<LinkToken> {
    CURRENT.with(|c| c.borrow().clone())
}
