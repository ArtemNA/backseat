//! One connection to the signaling server in one room: who is there, our own stream, and the
//! streams we watch. Shared by the desktop app and the command-line host and viewer, so the
//! gates test the same code the app runs.
//!
//! Two people may watch each other, so the same message kinds (ice, ping) flow both ways
//! between two peers. Kinds carry the sender's role: "v/" from a viewer to the streamer it
//! watches, "s/" from a streamer to its viewer.

use crate::clock::HostClock;
use crate::config::{HostConfig, Quality, ViewerConfig};
use crate::host::Host;
use crate::server_client::ServerClient;
use crate::signal::Outbox;
use crate::viewer::Viewer;
use crate::voice::{Voice, VoiceConfig};
use protocol::{ClientMsg, PeerId, PeerInfo, Resume, ServerMsg};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const TO_STREAMER: &str = "v/";
const TO_VIEWER: &str = "s/";
/// Voice chat between two members, both ways ("hi": I am in voice, "bye": I left it).
const VOICE: &str = "c/";
/// Hole punching between two members (`crate::punch`).
const PUNCH: &str = "p/";
/// The chat link between two members (`crate::chat`).
const CHAT: &str = "t/";
/// The pair's one connection (0.4.0, `crate::link`; made by `crate::chat`).
const LINK: &str = "m/";
/// "away 1": I am connected here but have another room open; "away 0": this one is open.
const AWAY: &str = "a/";
/// "game <name>": the game I am playing (0.4); "game" with nothing: none, or not shared here.
/// Older versions ignore it.
const GAME: &str = "g/";
/// "idle <seconds>": I am away from the computer, for that long already (0.5.1); "idle" with
/// nothing: here again. Older versions ignore it.
const IDLE: &str = "i/";
/// The longest time away that is believed.
const IDLE_MAX_SECS: u64 = 30 * 24 * 3600;
/// The longest game name taken from another member, in characters.
const GAME_NAME_MAX: usize = 80;
/// A viewer to the streamer: "my connection with you is new (on a punched hole), make yours
/// again". Not passed to the host's own messages.
const RESTART: &str = "restart";
/// "v/via": the viewer takes the stream over the pair's one connection (0.4, `crate::link`);
/// "s/via": the streamer sends it there. Older versions drop it and do as before.
const VIA: &str = "via";
/// A viewer's stream on its own connection this time (undoes a "via" left from before).
const OWN: &str = "own";

/// What changed, for the UI or a command-line report.
#[derive(Debug, Clone)]
pub enum Event {
    /// Everyone in the room, us included, after any change.
    Peers(Vec<PeerInfo>),
    ViewerJoined { viewer: PeerId, quality: Option<Quality> },
    /// `took_ms`: how long tearing down its branch took.
    ViewerLeft { viewer: PeerId, took_ms: u64 },
    /// A watched stream ended: the streamer stopped or left, or our window was closed.
    WatchEnded { streamer: PeerId, reason: String },
    /// Our stream stopped by itself: its capture failed for good (the window was closed).
    LiveEnded { reason: String },
    /// The connection to the signaling server is gone.
    Lost,
    /// A recoverable problem worth showing.
    Error(String),
    /// The other members who are in voice, after any change.
    VoiceMembers(Vec<PeerId>),
}

/// STREAMER_DEBUG_VOICE_SIGNAL: logs each voice message's kind, sent and received.
/// How long the offering side waits for the one connection before voice gets its own
/// (`Session::voice_connect`). STREAMER_TEST_VOICE_LINK_WAIT_SECS: another wait (tests).
fn voice_link_wait() -> Duration {
    Duration::from_secs(std::env::var("STREAMER_TEST_VOICE_LINK_WAIT_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(5))
}

/// The offering side's voice with `id` went its own way (the pair's one connection was not up
/// in time: a punch it took longer for, or it was being made anew). Once the one connection
/// has been up for 2 s in a row, the voice moves onto it and says "via" (the other side
/// follows, as at the start): one connection and one punch for the pair again. Checked once a
/// second while the voice with `id` is on its own connection. STREAMER_DEBUG_VOICE_NO_MOVE:
/// it stays (as in step 3).
fn voice_move_later(chat: Arc<crate::chat::ChatLinks>, voice: std::sync::Weak<Voice>, id: PeerId, out: Arc<dyn Outbox>, events: mpsc::Sender<Event>) {
    if std::env::var_os("STREAMER_DEBUG_VOICE_NO_MOVE").is_some() {
        return;
    }
    let chat = Arc::downgrade(&chat);
    std::thread::spawn(move || {
        let mut up_since: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let (Some(v), Some(c)) = (voice.upgrade(), chat.upgrade()) else { return };
            if !v.has(id) || v.is_linked(id) {
                return;
            }
            let Some(p) = c.peer(id) else { return };
            // Live: ICE and DTLS (what goes in before DTLS waits and comes at once, O4).
            if !p.live() {
                up_since = None;
                continue;
            }
            let since = *up_since.get_or_insert_with(Instant::now);
            if since.elapsed() < Duration::from_secs(2) {
                continue;
            }
            eprintln!("voice: the one connection with {id} is up now; the voice moves onto it");
            v.remove_peer(id);
            match v.add_peer_linked(id, out.clone(), p, true) {
                Ok(()) => out.send("via", ""),
                Err(e) => {
                    let _ = events.send(Event::Error(format!("voice with {id}: {e}")));
                }
            }
            return;
        }
    });
}

fn debug_voice_signal() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_VOICE_SIGNAL").is_some())
}

struct Logged {
    inner: Arc<dyn Outbox>,
    to: PeerId,
}

impl Outbox for Logged {
    fn send(&self, kind: &str, payload: &str) {
        eprintln!("voice signal: to {} {kind}", self.to);
        self.inner.send(kind, payload);
    }
}

/// Prefixes every kind it sends with the sender's role.
struct Tagged {
    inner: Arc<dyn Outbox>,
    tag: &'static str,
}

impl Outbox for Tagged {
    fn send(&self, kind: &str, payload: &str) {
        if no_tags() {
            self.inner.send(kind, payload);
        } else {
            self.inner.send(&format!("{}{kind}", self.tag), payload);
        }
    }
}

/// STREAMER_DEBUG_NO_TAGS sends kinds without roles and routes by "is it our viewer": the
/// spoiled variant for the mutual-watch gate.
fn no_tags() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_NO_TAGS").is_some())
}

/// One stream we watch.
pub struct Watch {
    pub streamer: PeerId,
    pub viewer: Arc<Viewer>,
    pub clock: HostClock,
    /// The quality last asked for ("720p30 2000"), None for the streamer's own.
    pub quality: Mutex<Option<String>>,
    link: Arc<dyn Outbox>,
    stop: Arc<AtomicBool>,
    /// The pair's one connection, if the stream may come over it (asked with "via").
    peer: Option<Arc<crate::link::Peer>>,
}

#[derive(Default)]
struct State {
    peers: Vec<PeerInfo>,
    host: Option<Arc<Host>>,
    /// Our viewers and the outboxes our host answers them through.
    viewers: HashMap<PeerId, Arc<dyn Outbox>>,
    /// Viewers that asked for the stream over the one connection ("via"), not added yet.
    via: std::collections::HashSet<PeerId>,
    /// Viewers whose subscribe waits for their chat hello (or the pair's link): off the
    /// "host-ops" thread, asked again every 200 ms for up to 20 s (round 7 of the review).
    /// Each wait's number and stream: a newer subscribe, or another stream, ends the old wait.
    waiting: HashMap<PeerId, (u64, usize)>,
    wait_gen: u64,
    watches: HashMap<PeerId, Arc<Watch>>,
    /// Watches being set up (their viewer and video process are made outside the lock): a
    /// second start for the same streamer meanwhile is refused, not made twice (seventh
    /// review: a double click left a hidden video process behind).
    starting: std::collections::HashSet<PeerId>,
    /// Our voice chat, while we are in it.
    voice: Option<Arc<Voice>>,
    /// Other members who said they are in voice.
    voice_members: std::collections::BTreeSet<PeerId>,
    /// Members whose voice path is being decided (`voice_connect`, up to 5 s): one at a time.
    voice_deciding: std::collections::HashSet<(PeerId, usize)>,
    /// Our microphone off and sound off, as the others are told ("c/state").
    voice_state: (bool, bool),
    /// The others' microphone off and sound off.
    voice_states: HashMap<PeerId, (bool, bool)>,
    /// We have another room open (told to the others, `set_away`).
    away: bool,
    /// Others who said they have another room open.
    away_peers: std::collections::HashSet<PeerId>,
    /// We are in a direct connection (this room kept in the background meanwhile, `set_in_direct`).
    in_direct: bool,
    /// Others who said they are in a direct connection.
    direct_peers: std::collections::HashSet<PeerId>,
    /// The game we tell the others we play (`set_game`).
    game: Option<String>,
    /// What the others said they play.
    game_peers: HashMap<PeerId, String>,
    /// Since when we are away from the computer, as the others are told (`set_idle`).
    idle: Option<Instant>,
    /// Since when the others said they are away from theirs.
    idle_peers: HashMap<PeerId, Instant>,
}

/// Work for our stream that may take seconds (a viewer's branch made or torn down, the first
/// viewer starting capture and encoding, a move to another layer), done in order on the
/// session's "host-ops" thread: voice, chat, punching and our watches' messages, handled on
/// the session thread, never wait for it.
enum HostOp {
    /// `wait`: a subscribe asked again while it waits (`add_viewer`): since when, which wait.
    Subscribe { viewer: PeerId, quality: Option<String>, wait: Option<(Instant, u64)> },
    /// Unsubscribed, or left the room.
    Drop { viewer: PeerId },
    /// After a reconnect: our viewers no longer in the room go.
    DropGone { here: Vec<PeerId> },
    /// A viewer's message to us ("v/" taken off).
    Signal { from: PeerId, kind: String, payload: String },
    /// A message with no role (STREAMER_DEBUG_NO_TAGS): ours as the streamer if from our
    /// viewer, else for our watch of them; decided in order with subscribing.
    Untagged { from: PeerId, kind: String, payload: String },
}

/// STREAMER_DEBUG_HOST_OPS_INLINE: work for our stream is done on the session thread, as
/// before (the spoiled variant).
fn host_ops_inline() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_HOST_OPS_INLINE").is_some())
}

/// STREAMER_DEBUG_WATCH_END_SYNC: a watch is torn down where it ends (the UI, the session
/// thread), as before (the spoiled variant).
fn watch_end_sync() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("STREAMER_DEBUG_WATCH_END_SYNC").is_some())
}

/// STREAMER_DEBUG_WATCH_END_SLOW_MS=<n>: tearing down a watch takes n ms more (tests).
fn watch_end_slow_ms() -> Option<u64> {
    static MS: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *MS.get_or_init(|| std::env::var("STREAMER_DEBUG_WATCH_END_SLOW_MS").ok().and_then(|v| v.trim().parse().ok()).filter(|ms| *ms > 0))
}

/// What a server message is, for the log of a slow one.
fn msg_kind(m: &ServerMsg) -> String {
    match m {
        ServerMsg::Signal { kind, .. } => kind.clone(),
        ServerMsg::PeerJoined { .. } => "peer joined".into(),
        ServerMsg::PeerUpdated { .. } => "peer updated".into(),
        ServerMsg::PeerLeft { .. } => "peer left".into(),
        ServerMsg::SubscribeRequest { .. } => "subscribe".into(),
        ServerMsg::UnsubscribeRequest { .. } => "unsubscribe".into(),
        ServerMsg::Welcome { .. } => "welcome".into(),
        ServerMsg::Error { .. } => "error".into(),
    }
}

/// Peer ids in a direct session (no server, beta): the one who invited and the invited.
pub const DIRECT_INVITER: PeerId = 1;
pub const DIRECT_INVITED: PeerId = 2;

pub struct Session {
    client: Arc<ServerClient>,
    /// A direct session: the server's part is played by a control connection to the one
    /// other person (`crate::direct`).
    pub direct: bool,
    pub id: PeerId,
    pub room: String,
    /// The room's display name from the server.
    pub title: Option<String>,
    state: Mutex<State>,
    events: mpsc::Sender<Event>,
    /// Held while joining voice: two joins at once (a double click) opened two voices.
    voice_join: Mutex<()>,
    /// Punches holes to members whose direct connection failed.
    pub puncher: Arc<crate::punch::Puncher>,
    /// Ourselves, for work started where only `&self` is at hand.
    me: std::sync::OnceLock<std::sync::Weak<Session>>,
    /// The chat links with the other members, once started (`start_chat`).
    chat: std::sync::OnceLock<Arc<crate::chat::ChatLinks>>,
    /// To the "host-ops" thread (`HostOp`); it ends with the session.
    host_ops: mpsc::Sender<HostOp>,
}

impl Session {
    /// Joins `room` as `name`. Events arrive on the returned receiver.
    pub fn join(url: &str, room: &str, name: &str) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        Self::join_titled(url, room, name, None)
    }

    /// Like `join`; `title` names the room if it is new.
    pub fn join_titled(url: &str, room: &str, name: &str, title: Option<&str>) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        Self::join_resuming(url, room, name, title, None)
    }

    /// Like `join_titled`, taking back the place an earlier start of the app kept (see
    /// `ServerClient::join_resuming`). That start's stream and watches are gone: the server
    /// and the streamers it watched are told so.
    pub fn join_resuming(url: &str, room: &str, name: &str, title: Option<&str>, resume: Option<Resume>) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        let (client, rx) = ServerClient::join_resuming(url, room, name, title, resume)?;
        let resumed = client.resumed;
        if client.resumed {
            eprintln!("session: took back our place {} from an earlier start", client.id);
            client.send(ClientMsg::SetStreaming { streaming: false });
            for p in client.peers.iter().filter(|p| p.streaming) {
                client.send(ClientMsg::Unsubscribe { streamer: p.id });
            }
        }
        let (s, events) = Self::run(client, rx, room, name, false)?;
        // That start may have been in voice: the others drop its connections and its place.
        if resumed {
            for id in s.peers().iter().map(|p| p.id).filter(|id| *id != s.id) {
                s.voice_link(id).send("bye", "");
            }
        }
        Ok((s, events))
    }

    /// A session over `client`, with server messages arriving on `rx`.
    fn run(client: Arc<ServerClient>, rx: mpsc::Receiver<ServerMsg>, room: &str, name: &str, direct: bool) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        let (tx, events) = mpsc::channel();
        let me = PeerInfo { id: client.id, name: name.into(), streaming: false };
        // Names as shown: cleaned (`shown_name`), from the first list on (round 10 of the review).
        let mut peers: Vec<PeerInfo> = client.peers.iter().cloned().map(|mut p| {
            p.name = shown_name(&p.name, p.id);
            p
        }).collect();
        peers.push(me);
        let c = client.clone();
        let puncher = crate::punch::Puncher::new(client.id, Arc::new(move |to, kind: &str, payload: &str| {
            c.to_peer(to).send(&format!("{PUNCH}{kind}"), payload);
        }));
        let (host_ops, ops) = mpsc::channel::<HostOp>();
        let s = Arc::new(Self {
            host_ops,
            puncher,
            id: client.id,
            room: room.into(),
            title: client.title.clone(),
            direct,
            client,
            state: Mutex::new(State { peers: peers.clone(), ..Default::default() }),
            events: tx,
            voice_join: Mutex::new(()),
            me: Default::default(),
            chat: Default::default(),
        });
        let _ = s.me.set(Arc::downgrade(&s));
        let _ = s.events.send(Event::Peers(peers));
        {
            let weak = Arc::downgrade(&s);
            s.puncher.on_info("watch", move |from, slot| {
                if let Some(s) = weak.upgrade() {
                    s.on_watch_info(from, slot);
                }
            });
        }
        // Ends when the session does (its sender goes with it).
        let weak = Arc::downgrade(&s);
        std::thread::Builder::new()
            .name("host-ops".into())
            .spawn(move || {
                while let Ok(op) = ops.recv() {
                    let Some(s) = weak.upgrade() else { return };
                    // A panic ends only this op: the queue goes on.
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.run_host_op(op))).is_err() {
                        eprintln!("session: a host op panicked; going on");
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let weak = Arc::downgrade(&s);
        std::thread::Builder::new()
            .name("session".into())
            .spawn(move || {
                while let Ok(m) = rx.recv() {
                    let Some(s) = weak.upgrade() else { return };
                    let (kind, t) = (msg_kind(&m), Instant::now());
                    s.dispatch(m);
                    let ms = t.elapsed().as_millis();
                    if ms > 100 {
                        eprintln!("session: dispatch took {ms} ms ({kind})");
                    }
                }
                if let Some(s) = weak.upgrade() {
                    let _ = s.events.send(Event::Lost);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok((s, events))
    }

    /// A direct session (no server, beta) with the person at the other end of `control`:
    /// a room of two. What we would send the server goes to them, and what they send comes
    /// back as the server would put it, so streaming and watching work as in a room, both
    /// ways. Ends (Event::Lost) when the control connection closes.
    pub fn direct(control: Arc<crate::direct::Control>, name: &str, other_name: &str, inviter: bool) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        let (me, other) = if inviter { (DIRECT_INVITER, DIRECT_INVITED) } else { (DIRECT_INVITED, DIRECT_INVITER) };
        let (client, out) = ServerClient::local(me, vec![PeerInfo { id: other, name: shown_name(other_name, other), streaming: false }]);
        let (tx, rx) = mpsc::channel::<ServerMsg>();
        // Ours to them, as the server's protocol.
        let c = control.clone();
        std::thread::Builder::new()
            .name("direct-out".into())
            .spawn(move || {
                while let Ok(m) = out.recv() {
                    c.send(&m.to_json());
                }
            })
            .map_err(|e| e.to_string())?;
        // Theirs to us, as the server would deliver it.
        let tx = Arc::new(Mutex::new(Some(tx)));
        let (t, other_name) = (tx.clone(), other_name.to_string());
        control.on_message(move |text| {
            let Ok(m) = protocol::parse_client(&text) else { return };
            let msg = match m {
                ClientMsg::SetStreaming { streaming } => ServerMsg::PeerUpdated { peer: PeerInfo { id: other, name: other_name.clone(), streaming } },
                ClientMsg::Subscribe { streamer, quality } if streamer == me => ServerMsg::SubscribeRequest { viewer: other, quality },
                ClientMsg::Unsubscribe { streamer } if streamer == me => ServerMsg::UnsubscribeRequest { viewer: other },
                ClientMsg::Signal { to, kind, payload } if to == me => ServerMsg::Signal { from: other, kind, payload },
                ClientMsg::Leave => ServerMsg::PeerLeft { id: other },
                _ => return,
            };
            let left = matches!(msg, ServerMsg::PeerLeft { .. });
            let mut guard = t.lock().unwrap();
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(msg);
            }
            // The other person left: a room of two is over.
            if left {
                guard.take();
            }
        });
        // The connection gone: the session ends as when a server is lost.
        control.on_close(move || {
            tx.lock().unwrap().take();
        });
        Self::run(client, rx, "direct", name, true)
    }

    /// What a later start of the app needs to take this place back.
    /// The connection to the server broke and is being made again.
    pub fn reconnecting(&self) -> bool {
        self.client.reconnecting.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The latest round trip to the signaling server (ms), None before one (and in a direct
    /// session, which has no server).
    pub fn server_rtt_ms(&self) -> Option<u64> {
        Some(self.client.rtt_ms.load(std::sync::atomic::Ordering::Relaxed)).filter(|v| *v > 0)
    }

    pub fn resume(&self) -> Option<Resume> {
        self.client.resume.clone()
    }

    /// Leaves and waits up to `wait` until the server is told: for an app about to exit.
    /// Closes the room's connection with no Leave (see `ServerClient::close_keeping_place`).
    pub fn close_keeping_place(&self) {
        if let Some(c) = self.chat() {
            c.stop();
        }
        self.client.close_keeping_place();
    }

    /// Watching, streaming or in voice here.
    pub fn busy(&self) -> bool {
        !self.watching().is_empty() || self.host().is_some() || self.voice().is_some()
    }

    pub fn leave_and_wait(&self, wait: Duration) {
        self.leave();
        self.client.leave_and_wait(wait);
    }

    pub fn peers(&self) -> Vec<PeerInfo> {
        self.state.lock().unwrap().peers.clone()
    }

    /// Our stream, while we stream.
    pub fn host(&self) -> Option<Arc<Host>> {
        self.state.lock().unwrap().host.clone()
    }

    /// A peer started punching for a stream connection with us (its failure came first):
    /// ours joins in if that connection is not up. Slot "w<streamer>": we are the streamer
    /// and they watch, or they are the streamer we watch.
    fn on_watch_info(self: &Arc<Self>, from: PeerId, slot: &str) {
        if slot == crate::punch::watch_slot(self.id) {
            if let Some((w, false)) = self.host().and_then(|h| h.viewer_connection(from)) {
                eprintln!("host: viewer {from} started punching; joining in");
                self.viewer_failed(from, w, false);
            }
        } else if slot == crate::punch::watch_slot(from) {
            let w = self.state.lock().unwrap().watches.get(&from).cloned();
            // Not a connection on a punched hole: it is coming up on it (its failure, if it
            // comes, is final), and joining would give it up.
            if let Some(w) = w.filter(|w| !w.viewer.connected() && !w.viewer.on_hole()) {
                eprintln!("viewer: {from} started punching; joining in");
                let conn = w.viewer.webrtc();
                self.watch_failed(w, conn, false);
            }
        }
    }

    /// Our connection `w` with a viewer failed. One that never came up: a hole is punched for
    /// it and kept for the viewer's next connection; the viewer, punching too, makes its own
    /// again on its hole and asks us to start over ("restart"). One that worked: as before
    /// (nothing; the viewer sees the stream stop). STREAMER_DEBUG_PUNCH_OFF: no punching.
    fn viewer_failed(self: &Arc<Self>, viewer: PeerId, w: gst::Element, was_up: bool) {
        self.punch_for_viewer(viewer, w, was_up, false);
    }

    /// `viewer_failed`, or (`early`) a punch at the start of the connection when the NAT kinds
    /// say so (`Puncher::punch_early`); when they do not, the direct try goes on.
    fn punch_for_viewer(self: &Arc<Self>, viewer: PeerId, w: gst::Element, was_up: bool, early: bool) {
        if was_up || std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_some() {
            return;
        }
        let me = Arc::downgrade(self);
        std::thread::spawn(move || {
            let Some(s) = me.upgrade() else { return };
            let Some(host) = s.host() else { return };
            // Held by an early punch: the failure is noted in the same step, and handled when
            // that punch ends without a hole.
            let Some(punching) = host.claim_viewer(viewer, &w, (!early).then_some(was_up)) else { return };
            let (puncher, slot) = (s.puncher.clone(), crate::punch::watch_slot(s.id));
            drop(s);
            let current = || host.viewer_connection(viewer).is_some_and(|(c, _)| c == w);
            let started = std::time::Instant::now();
            // Not shown as punching for an early one (most come to nothing at once).
            punching.store(!early, Ordering::SeqCst);
            let hole = if early {
                match puncher.punch_early(viewer, &slot) {
                    Ok(Some(hole)) => Some(hole),
                    _ => {
                        punching.store(false, Ordering::SeqCst);
                        if let (Some(was_up), Some(s)) = (host.unclaim_viewer(viewer, &w).filter(|_| !crate::punch::missed_off()), me.upgrade()) {
                            s.punch_for_viewer(viewer, w, was_up, false);
                        }
                        return;
                    }
                }
            } else {
                puncher.punch_waiting(viewer, &slot, current)
            };
            punching.store(false, Ordering::SeqCst);
            // Not for a connection that came up meanwhile: a later one would take a hole the
            // viewer does not use.
            let up = host.viewer_connection(viewer).is_some_and(|(c, up)| c == w && up);
            if let Some(hole) = hole.filter(|_| current() && !up) {
                host.set_pinned(viewer, hole);
                puncher.send_done(viewer, &slot);
                // An early hole: the viewer, with its own, restarts at once (this branch is
                // replaced). One that does not came out without a hole (one side's punch
                // only): give the claim back after a while, and handle a failure told
                // meanwhile, so the punch after the failure can still bring us together.
                if early {
                    let waiting = || host.viewer_connection(viewer).is_some_and(|(c, up)| c == w && !up);
                    let t = std::time::Instant::now();
                    // Not past the viewer's punch after its failure: it means the viewer has
                    // no hole, and its punch waits for ours only a few seconds. (Not our own
                    // failure: an easy + hard pair's direct try fails meanwhile as a rule.)
                    while waiting() && !puncher.failure_info_since(viewer, &slot, started) && t.elapsed() < Duration::from_secs(10) {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    if waiting() {
                        eprintln!("host: viewer {viewer} did not start over on its hole; waiting for its failure as usual");
                        host.unpin(viewer, &w);
                        let failed = host.unclaim_viewer(viewer, &w).filter(|_| !crate::punch::missed_off());
                        if let (Some(was_up), Some(s)) = (failed, me.upgrade()) {
                            s.punch_for_viewer(viewer, w, was_up, false);
                        }
                    }
                }
            }
        });
    }

    /// Our connection `conn` with the streamer of `w` failed. One that never came up: a
    /// hole is punched; once the streamer has kept its side ("done"), the connection is made
    /// again on it (the window and decoder stay) and the streamer asked to start over.
    /// One that worked, or no hole: as before (the watch shows no connection).
    fn watch_failed(self: &Arc<Self>, w: Arc<Watch>, conn: gst::Element, was_up: bool) {
        // Over the one connection the watch's own one is never used (its timer runs out).
        if w.viewer.on_link() {
            return;
        }
        self.punch_for_watch(w, conn, was_up, false);
    }

    /// `watch_failed`, or (`early`) a punch at the start of the watch when the NAT kinds say
    /// so; when they do not, the direct try goes on (its failure is handled when it comes).
    fn punch_for_watch(self: &Arc<Self>, w: Arc<Watch>, conn: gst::Element, was_up: bool, early: bool) {
        let me = Arc::downgrade(self);
        std::thread::spawn(move || {
            let Some(s) = me.upgrade() else { return };
            let streamer = w.streamer;
            let mine = |s: &Session| s.state.lock().unwrap().watches.get(&streamer).is_some_and(|x| Arc::ptr_eq(x, &w)) && w.viewer.webrtc() == conn;
            if !mine(&s) {
                return;
            }
            // Held by an early punch: the failure is noted in the same step, and handled when
            // that punch ends without a hole.
            if !w.viewer.claim_or_note(&conn, (!early).then_some(was_up)) {
                return;
            }
            // A connection on a punched hole already: punching again would go round and round.
            if was_up || w.viewer.on_hole() || std::env::var_os("STREAMER_DEBUG_PUNCH_OFF").is_some() {
                if early {
                    w.viewer.unclaim();
                } else {
                    w.viewer.give_up();
                }
                return;
            }
            let (puncher, slot) = (s.puncher.clone(), crate::punch::watch_slot(streamer));
            drop(s);
            let current = || me.upgrade().is_some_and(|s| mine(&s));
            let started = std::time::Instant::now();
            // Not shown as punching for an early one: most come to nothing at once (a direct
            // connection may work), and the UI must not flash for them.
            w.viewer.punching.store(!early, Ordering::SeqCst);
            let hole = if early {
                match puncher.punch_early(streamer, &slot) {
                    Ok(Some(hole)) => Some(hole),
                    _ => {
                        if let (Some(was_up), Some(s)) = (w.viewer.unclaim_taking_missed().filter(|_| !crate::punch::missed_off()), me.upgrade()) {
                            s.punch_for_watch(w.clone(), conn.clone(), was_up, false);
                        }
                        return;
                    }
                }
            } else {
                puncher.punch_waiting(streamer, &slot, current)
            };
            let hole = hole.filter(|_| {
                // The streamer keeps its hole first, or its new connection would not use it.
                // An early one: in short steps, not past a failure noted meanwhile (the
                // streamer's punch after its failure: it has no hole).
                let done = if early {
                    let t = std::time::Instant::now();
                    loop {
                        if puncher.wait_done(streamer, &slot, started, Duration::from_millis(200)) {
                            break true;
                        }
                        if puncher.failure_info_since(streamer, &slot, started) || t.elapsed() >= Duration::from_secs(8) {
                            break false;
                        }
                    }
                } else {
                    puncher.wait_done(streamer, &slot, started, Duration::from_secs(8))
                };
                if !done {
                    // An early punch: the streamer got no hole (one side's punch only), so
                    // its new connection would not come on ours; the direct try goes on, and
                    // the punch after its failure is still to come.
                    if early {
                        eprintln!("viewer: {streamer} got no hole of its own; going on without ours");
                        return false;
                    }
                    eprintln!("viewer: {streamer} did not say its hole is ready; starting over anyway");
                }
                current()
            });
            w.viewer.punching.store(false, Ordering::SeqCst);
            if !current() {
                return;
            }
            // It came up meanwhile (late candidates while punching), hole or not: it works,
            // keep it; a later failure of it is handled again.
            if w.viewer.connected() {
                eprintln!("viewer: the connection with {streamer} came up meanwhile; keeping it");
                w.viewer.unclaim();
                return;
            }
            // No hole; or media came through it before it failed (it came up and broke while
            // we punched): its branches are built, so it is not replaced.
            let Some(hole) = hole.filter(|_| !w.viewer.media_came()) else {
                if early {
                    // Give the claim back; a failure told meanwhile is handled now.
                    let failed = w.viewer.unclaim_taking_missed().filter(|_| !crate::punch::missed_off());
                    if let (Some(was_up), Some(s)) = (failed, me.upgrade()) {
                        s.punch_for_watch(w.clone(), conn.clone(), was_up, false);
                    }
                } else {
                    w.viewer.give_up();
                }
                return;
            };
            eprintln!("viewer: connecting with {streamer} again through a punched hole (local port {})", hole.port);
            match w.viewer.rebuild(hole) {
                Ok(()) => w.link.send(RESTART, ""),
                Err(e) => {
                    eprintln!("viewer: cannot make the connection again: {e}");
                    w.viewer.give_up();
                }
            }
        });
    }

    fn me_arc(&self) -> Option<Arc<Session>> {
        self.me.get().and_then(|w| w.upgrade())
    }

    /// Starts streaming with `cfg`. The encoder only runs while someone watches.
    /// A capture that fails for good (its window closed) ends the stream as Stop does, and
    /// `Event::LiveEnded` says why; the viewers would otherwise keep its last frame.
    pub fn start_streaming(self: &Arc<Self>, cfg: HostConfig) -> Result<Arc<Host>, String> {
        let host = Arc::new(Host::new(cfg)?);
        {
            let mut st = self.state.lock().unwrap();
            if st.host.is_some() {
                return Err("already streaming".into());
            }
            st.host = Some(host.clone());
        }
        self.client.send(ClientMsg::SetStreaming { streaming: true });
        self.set_streaming_flag(true);
        let me = Arc::downgrade(self);
        {
            let (puncher, slot) = (self.puncher.clone(), crate::punch::watch_slot(self.id));
            host.on_probing(Arc::new(move |viewer| puncher.probing(viewer, &slot)));
        }
        host.on_viewer_failed(Arc::new(move |viewer, w, was_up| {
            // Off webrtcbin's thread (the session taken here may be the last reference).
            let me = me.clone();
            std::thread::spawn(move || {
                if let Some(s) = me.upgrade() {
                    s.viewer_failed(viewer, w, was_up);
                }
            });
        }));
        let (s, h) = (Arc::downgrade(self), Arc::downgrade(&host));
        host.on_source_lost(Box::new(move |reason| {
            let (s, h) = (s.clone(), h.clone());
            // Off the bus thread: stopping waits for the pipeline.
            std::thread::spawn(move || {
                let (Some(s), Some(h)) = (s.upgrade(), h.upgrade()) else { return };
                // Only the stream it belongs to (not a newer one started since).
                if !s.host().is_some_and(|cur| Arc::ptr_eq(&cur, &h)) {
                    return;
                }
                eprintln!("host: source lost ({reason}): the stream ends");
                s.stop_streaming();
                let _ = s.events.send(Event::LiveEnded { reason });
            });
        }));
        Ok(host)
    }

    /// Stops our stream; its viewers get told by the server.
    pub fn stop_streaming(&self) {
        let host = {
            let mut st = self.state.lock().unwrap();
            st.viewers.clear();
            st.waiting.clear();
            st.host.take()
        };
        self.client.send(ClientMsg::SetStreaming { streaming: false });
        self.set_streaming_flag(false);
        if let Some(h) = host {
            h.stop();
        }
    }

    fn set_streaming_flag(&self, on: bool) {
        let peers = {
            let mut st = self.state.lock().unwrap();
            if let Some(me) = st.peers.iter_mut().find(|p| p.id == self.id) {
                me.streaming = on;
            }
            st.peers.clone()
        };
        let _ = self.events.send(Event::Peers(peers));
    }

    /// Starts watching `streamer`, at `quality` if given ("720p30 2000"). The video opens in
    /// its own native window unless `cfg.headless`.
    pub fn watch(self: &Arc<Self>, streamer: PeerId, cfg: ViewerConfig, quality: Option<String>) -> Result<Arc<Watch>, String> {
        {
            let mut st = self.state.lock().unwrap();
            if st.watches.contains_key(&streamer) || !st.starting.insert(streamer) {
                return Err(format!("already watching {streamer}"));
            }
        }
        // Taken off again however watch_new ends, a panic too (else no later watch of them).
        struct Started<'a>(&'a Session, PeerId);
        impl Drop for Started<'_> {
            fn drop(&mut self) {
                if let Ok(mut st) = self.0.state.lock() {
                    st.starting.remove(&self.1);
                }
            }
        }
        let _started = Started(self, streamer);
        self.watch_new(streamer, cfg, quality)
    }

    /// How media may go with `id` (round 5 of the review, the user's call): Some(true) only over
    /// the pair's link it proves itself on (a 0.5 member, or one seen with a 0.5 link), Some(false)
    /// any way, as before (0.4, or no chat that asks for proofs), None: not known within `wait`
    /// (no chat hello from them): no media then.
    fn media_way(&self, id: PeerId, wait: Duration) -> Option<bool> {
        let Some(c) = self.chat() else { return Some(false) };
        let t = Instant::now();
        loop {
            if let Some(s) = c.strict(id) {
                return Some(s);
            }
            if t.elapsed() >= wait {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn watch_new(self: &Arc<Self>, streamer: PeerId, cfg: ViewerConfig, quality: Option<String>) -> Result<Arc<Watch>, String> {
        let link: Arc<dyn Outbox> = Arc::new(Tagged { inner: self.client.to_peer(streamer), tag: TO_STREAMER });
        let clock = HostClock::default();
        // The stream over the pair's one connection, where there is one and it is up (not with
        // a TURN server of the watch's own: the one connection has none). One not up yet (its
        // direct try fails only after 20 s, and then it punches) leaves the stream its own
        // connection, as 0.3.1 had, with its early punch: video came in 24 s on the one
        // connection between NATs that need a hole, in 14 at most on its own (watch-punch).
        // A 0.5 streamer: only over the pair's link it proves itself on, never a connection of the
        // stream's own (a server in between could make the pair's fail to get the stream there:
        // round 5 of the review). Waited for: its chat hello, then that link up.
        // One wait for both (its hello comes only once the pair's link is up: a link that needs a
        // hole took 24 s): 60 s in all (round 6 of the review).
        let since = Instant::now();
        let strict = match self.media_way(streamer, Duration::from_secs(60)) {
            Some(s) => s,
            None => return Err(format!("nothing from {streamer} in 60 s to say who it is: no stream")),
        };
        let peer = if cfg.ice.turn.is_none() || strict { self.chat().and_then(|c| c.peer(streamer)) } else { None };
        // A 0.4 streamer (the pair has a one connection) is told our choice either way.
        let pair = peer.is_some();
        let peer = match peer {
            Some(p) if strict => {
                while !p.up() && since.elapsed() < Duration::from_secs(60) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if !p.up() {
                    return Err(format!("the pair's connection with {streamer} is not up: a 0.5 member's stream goes over it only"));
                }
                // Still theirs to watch after the wait (they may have stopped, or left).
                if !self.state.lock().unwrap().peers.iter().any(|x| x.id == streamer && x.streaming) {
                    return Err(format!("{streamer} stopped streaming while the connection was made"));
                }
                Some(p)
            }
            None if strict => return Err(format!("no pair's connection with {streamer}: a 0.5 member's stream goes over it only")),
            Some(p) if !p.up() && std::env::var_os("STREAMER_DEBUG_LINK_ANY").is_none() => {
                eprintln!("viewer: the one connection with {streamer} is not up; the stream gets its own");
                None
            }
            p => p,
        };
        let viewer = Arc::new(Viewer::new(cfg, clock.clone(), link.clone())?);
        viewer.start()?;
        if let Some(p) = &peer {
            viewer.receive_from(p);
            // A 0.5 streamer's stream comes over this link only: from now on, not after its
            // "via" (until then an offer in its name was taken: round 7 of the review).
            if strict {
                viewer.via_link(p.clone());
            }
        }
        #[cfg(windows)]
        if let (Some(win), Some(p)) = (viewer.window.clone(), self.peers().into_iter().find(|p| p.id == streamer)) {
            win.set_title(&p.name);
        }
        let w = Arc::new(Watch {
            streamer,
            viewer,
            clock,
            quality: Mutex::new(quality.clone()),
            link,
            stop: Arc::new(AtomicBool::new(false)),
            peer,
        });
        self.state.lock().unwrap().watches.insert(streamer, w.clone());
        {
            let (me, weak_w) = (Arc::downgrade(self), Arc::downgrade(&w));
            w.viewer.on_failed(Arc::new(move |conn, was_up| {
                // Off webrtcbin's thread (what is taken here may be the last reference).
                let (me, weak_w) = (me.clone(), weak_w.clone());
                std::thread::spawn(move || {
                    if let (Some(s), Some(w)) = (me.upgrade(), weak_w.upgrade()) {
                        s.watch_failed(w, conn, was_up);
                    }
                });
            }));
        }
        // Tests only: STREAMER_DEBUG_VIEW_STALE_VIA: a "via" first, as one left from a watch
        // whose subscribe the server turned down (the streamer was stopping).
        if pair && std::env::var_os("STREAMER_DEBUG_VIEW_STALE_VIA").is_some() {
            w.link.send(VIA, crate::link::VERSION);
        }
        // Before subscribing: the streamer knows it when it adds us. A "via" it kept from a
        // watch that never reached it is undone with "own", or the stream went to the one
        // connection we do not listen on: no picture and no way back (review 2026-12-03).
        // STREAMER_DEBUG_VIEW_NO_OWN: not undone (the spoiled variant).
        if w.peer.is_some() {
            w.link.send(VIA, crate::link::VERSION);
        } else if pair && std::env::var_os("STREAMER_DEBUG_VIEW_NO_OWN").is_none() {
            w.link.send(OWN, "");
        }
        self.client.send(ClientMsg::Subscribe { streamer, quality });
        // Punch at once beside the direct try, if the NAT kinds say so (not over the one
        // connection: that one punches for itself).
        if w.peer.is_none() {
            self.punch_for_watch(w.clone(), w.viewer.webrtc(), false, true);
        }
        // Clock sync for latency figures; also notices a closed window.
        let (weak, w2) = (Arc::downgrade(self), w.clone());
        std::thread::spawn(move || {
            // Tests only: STREAMER_DEBUG_PING_DELAY_MS: the server's ping goes that much after it
            // is stamped (an uneven way, as through a far server): a clock from it is off by half.
            let ping_delay = std::env::var("STREAMER_DEBUG_PING_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok());
            while !w2.stop.load(Ordering::SeqCst) {
                let stamp = w2.clock.local_ns().to_string();
                match ping_delay {
                    Some(ms) => {
                        let l = w2.link.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(ms));
                            l.send("ping", &stamp);
                        });
                    }
                    None => w2.link.send("ping", &stamp),
                }
                // Also over the pair's own link, where it is up (a direct round trip, not the
                // server's ~400 ms). STREAMER_DEBUG_CLOCK_VIA_SERVER: the server's only, as before.
                if std::env::var_os("STREAMER_DEBUG_CLOCK_VIA_SERVER").is_none() {
                    if let Some(c) = weak.upgrade().and_then(|s| s.chat()) {
                        c.send_text(w2.streamer, &format!("{}{}", crate::chat::CLOCK_PING, w2.clock.local_ns()));
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
                // Ended meanwhile (Stop closes its window): not "window closed" now. A new watch
                // of the same streamer, started within these 200 ms, was ended by this thread.
                // STREAMER_DEBUG_OLD_WATCH_ENDS_NEW: the old way, the spoiled variant.
                let spoiled = std::env::var_os("STREAMER_DEBUG_OLD_WATCH_ENDS_NEW").is_some();
                if w2.stop.load(Ordering::SeqCst) && !spoiled {
                    return;
                }
                let end = |reason: &str| {
                    if let Some(s) = weak.upgrade() {
                        // Only this watch, never a newer one of the same streamer.
                        s.end_watch_of(&w2, reason, spoiled);
                    }
                };
                // The video process crashed again and again: the watch ends, and says so.
                if w2.viewer.video_failed() {
                    end("the video stopped working");
                    return;
                }
                if w2.viewer.window_closed() {
                    end("window closed");
                    return;
                }
            }
        });
        Ok(w)
    }

    /// Asks the streamer for another quality for this watch.
    pub fn set_watch_quality(&self, streamer: PeerId, quality: &str) {
        if let Some(w) = self.state.lock().unwrap().watches.get(&streamer) {
            w.link.send(crate::host::QUALITY_MSG, quality);
            *w.quality.lock().unwrap() = Some(quality.to_string());
        }
    }

    pub fn unwatch(&self, streamer: PeerId) {
        self.end_watch(streamer, "stopped", true);
    }

    pub fn watching(&self) -> Vec<Arc<Watch>> {
        self.state.lock().unwrap().watches.values().cloned().collect()
    }

    /// Ends `w` if it is still the watch of its streamer (checked and taken under one lock, so
    /// a newer watch of the same streamer is never ended). `any`: whichever it is (the spoiled
    /// variant of the gate).
    fn end_watch_of(&self, w: &Arc<Watch>, reason: &str, any: bool) {
        let taken = {
            let mut st = self.state.lock().unwrap();
            let mine = st.watches.get(&w.streamer).is_some_and(|x| Arc::ptr_eq(x, w));
            if mine || any { st.watches.remove(&w.streamer) } else { None }
        };
        if let Some(w) = taken {
            self.finish_watch(w, reason, true);
        }
    }

    fn end_watch(&self, streamer: PeerId, reason: &str, unsubscribe: bool) {
        let Some(w) = self.state.lock().unwrap().watches.remove(&streamer) else { return };
        self.finish_watch(w, reason, unsubscribe);
    }

    fn finish_watch(&self, w: Arc<Watch>, reason: &str, unsubscribe: bool) {
        let streamer = w.streamer;
        w.stop.store(true, Ordering::SeqCst);
        if let Some(p) = &w.peer {
            w.viewer.leave_link(p);
        }
        if unsubscribe {
            self.client.send(ClientMsg::Unsubscribe { streamer });
        }
        // The pipeline's stop can take a while (up to the sound's reserve, 0.4 s, and more if
        // an element hangs): on its own thread, so neither the UI nor the session thread waits
        // for it. The watch is out of the list already, so a new watch of the same streamer
        // can start meanwhile (its own pipeline and window). Told when done, as before.
        // STREAMER_DEBUG_WATCH_END_SYNC: here, as before (the spoiled variant).
        let events = self.events.clone();
        let reason = reason.to_string();
        // Off the screen at once (a command to the video process): the window closes only
        // after the pipeline stops, and the watch is no longer among those the app places
        // or hides.
        #[cfg(windows)]
        if let Some(win) = &w.viewer.window {
            win.set_hidden(true);
        }
        let teardown = move || {
            use gst::prelude::*;
            if let Some(ms) = watch_end_slow_ms() {
                eprintln!("session: (test) tearing down the watch of {streamer} takes {ms} ms more");
                std::thread::sleep(Duration::from_millis(ms));
            }
            let _ = w.viewer.pipeline.set_state(gst::State::Null);
            // The video window goes with the watch.
            #[cfg(windows)]
            if let Some(win) = &w.viewer.window {
                win.close();
            }
            let _ = events.send(Event::WatchEnded { streamer, reason });
        };
        if watch_end_sync() {
            teardown();
        } else {
            // Handed over once the thread runs: with no thread, here.
            let (tx, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
            match std::thread::Builder::new().name("watch-end".into()).spawn(move || {
                if let Ok(f) = rx.recv() {
                    f();
                }
            }) {
                Ok(_) => {
                    let _ = tx.send(Box::new(teardown));
                }
                Err(e) => {
                    eprintln!("session: no thread to end the watch on ({e}); here");
                    teardown();
                }
            }
        }
    }

    /// Ends our watches and our stream here, staying in the room.
    pub fn leave_activity(&self) {
        let ids: Vec<PeerId> = self.state.lock().unwrap().watches.keys().copied().collect();
        for id in ids {
            self.end_watch(id, "left the room", true);
        }
        if self.host().is_some() {
            self.stop_streaming();
        }
        if self.voice().is_some() {
            self.leave_voice();
        }
    }

    /// Leaves the room: ends watches and our stream.
    pub fn leave(&self) {
        let ids: Vec<PeerId> = self.state.lock().unwrap().watches.keys().copied().collect();
        for id in ids {
            self.end_watch(id, "left the room", true);
        }
        if self.host().is_some() {
            self.stop_streaming();
        }
        self.leave_voice();
        if let Some(c) = self.chat() {
            c.stop();
        }
        // On purpose: the server drops us now instead of keeping our place for a reconnect.
        self.client.send(ClientMsg::Leave);
    }

    /// Starts the chat links with every other member (and with each who comes later); in a
    /// direct session, with the other person (its messages go over the direct connection).
    /// Once; later calls return the same links. STREAMER_DEBUG_NO_DIRECT_CHAT: none in a direct
    /// session, as before (the spoiled variant).
    pub fn start_chat(&self, ice: crate::config::IceConfig) -> Option<Arc<crate::chat::ChatLinks>> {
        if self.direct && std::env::var_os("STREAMER_DEBUG_NO_DIRECT_CHAT").is_some() {
            return None;
        }
        let mut new = false;
        let chat = self.chat.get_or_init(|| {
            new = true;
            let client = self.client.clone();
            // The chat adds "t/" or "m/" itself (`crate::chat`).
            crate::chat::ChatLinks::new(self.id, ice, self.puncher.clone(), move |to| client.to_peer(to))
        });
        if new {
            // Clock pings over the pair's own link (`chat::CLOCK_PING`): as the stream's "ping"
            // over the signaling server, answered with our stream's running time; their pongs go
            // to the watch of that streamer. The clock keeps the quickest way's pings.
            let me = self.me.get().cloned();
            chat.on_clock(move |from, text| {
                let s = me.as_ref()?.upgrade()?;
                if let Some(sent) = text.strip_prefix(crate::chat::CLOCK_PING) {
                    let now = s.host()?.running_time()?;
                    return Some(format!("{}{sent} {now}", crate::chat::CLOCK_PONG));
                }
                if let Some(p) = text.strip_prefix(crate::chat::CLOCK_PONG) {
                    if let Some(w) = s.state.lock().unwrap().watches.get(&from).cloned() {
                        w.clock.on_pong(p);
                    }
                }
                None
            });
            for id in self.peers().iter().map(|p| p.id) {
                chat.hello(id);
            }
        }
        Some(chat.clone())
    }

    pub fn chat(&self) -> Option<Arc<crate::chat::ChatLinks>> {
        self.chat.get().cloned()
    }

    /// Tells the others whether we have another room open (this one kept in the background):
    /// they show us as "in another room". Only on a change.
    pub fn set_away(&self, away: bool) {
        let others = {
            let mut st = self.state.lock().unwrap();
            if st.away == away {
                return;
            }
            st.away = away;
            st.peers.iter().map(|p| p.id).filter(|id| *id != self.id).collect::<Vec<_>>()
        };
        for id in others {
            self.tell_away(id);
        }
    }

    /// Tells the others whether we are in a direct connection (0.5; this room is in the
    /// background meanwhile): they show "in a direct connection" instead of "in another room".
    /// Older versions ignore it (they show the "away" sent with it). Only on a change.
    pub fn set_in_direct(&self, on: bool) {
        let others = {
            let mut st = self.state.lock().unwrap();
            if st.in_direct == on {
                return;
            }
            st.in_direct = on;
            st.peers.iter().map(|p| p.id).filter(|id| *id != self.id).collect::<Vec<_>>()
        };
        for id in others {
            self.tell_in_direct(id);
        }
    }

    fn tell_in_direct(&self, id: PeerId) {
        let on = self.state.lock().unwrap().in_direct;
        self.client.to_peer(id).send(&format!("{AWAY}direct"), if on { "1" } else { "0" });
    }

    /// Members who are in a direct connection.
    pub fn direct_peers(&self) -> std::collections::HashSet<PeerId> {
        self.state.lock().unwrap().direct_peers.clone()
    }

    fn tell_away(&self, id: PeerId) {
        let away = self.state.lock().unwrap().away;
        self.client.to_peer(id).send(&format!("{AWAY}away"), if away { "1" } else { "0" });
    }

    /// Tells the others which game we play (None: none, or not shared in this room). Only on
    /// a change; who joins later hears it then.
    pub fn set_game(&self, game: Option<String>) {
        let others = {
            let mut st = self.state.lock().unwrap();
            if st.game == game {
                return;
            }
            st.game = game;
            st.peers.iter().map(|p| p.id).filter(|id| *id != self.id).collect::<Vec<_>>()
        };
        for id in others {
            self.tell_game(id);
        }
    }

    fn tell_game(&self, id: PeerId) {
        let game = self.state.lock().unwrap().game.clone().unwrap_or_default();
        self.client.to_peer(id).send(&format!("{GAME}game"), &game);
    }

    /// Tells the others that we are away from the computer, for that long already (None: here,
    /// or not shown). Only when that changes; who joins later hears it then.
    pub fn set_idle(&self, idle: Option<Duration>) {
        let others = {
            let mut st = self.state.lock().unwrap();
            if st.idle.is_some() == idle.is_some() {
                return;
            }
            st.idle = idle.map(|d| Instant::now().checked_sub(d).unwrap_or_else(Instant::now));
            st.peers.iter().map(|p| p.id).filter(|id| *id != self.id).collect::<Vec<_>>()
        };
        for id in others {
            self.tell_idle(id);
        }
    }

    fn tell_idle(&self, id: PeerId) {
        let idle = self.state.lock().unwrap().idle.map(|at| at.elapsed().as_secs().to_string()).unwrap_or_default();
        self.client.to_peer(id).send(&format!("{IDLE}idle"), &idle);
    }

    /// How long the others are away from their computers, those who said so.
    pub fn idle_peers(&self) -> HashMap<PeerId, Duration> {
        self.state.lock().unwrap().idle_peers.iter().map(|(id, at)| (*id, at.elapsed())).collect()
    }

    /// The games the others said they play.
    pub fn game_peers(&self) -> HashMap<PeerId, String> {
        self.state.lock().unwrap().game_peers.clone()
    }

    /// Members who have another room open.
    pub fn away_peers(&self) -> std::collections::HashSet<PeerId> {
        self.state.lock().unwrap().away_peers.clone()
    }

    /// Joins the room's voice chat: everyone else in it connects with us.
    pub fn join_voice(&self, cfg: VoiceConfig) -> Result<Arc<Voice>, String> {
        // STREAMER_DEBUG_VOICE_JOIN_UNLOCKED: no lock (the spoiled variant for a double join).
        let _one = if std::env::var_os("STREAMER_DEBUG_VOICE_JOIN_UNLOCKED").is_none() { Some(self.voice_join.lock().unwrap_or_else(|e| e.into_inner())) } else { None };
        if let Some(v) = self.voice() {
            return Ok(v);
        }
        let voice = Voice::new(cfg)?;
        voice.set_puncher(self.puncher.clone());
        let events = self.events.clone();
        voice.on_mic_error(move |e| {
            let _ = events.send(Event::Error(format!("microphone: {e}")));
        });
        let (others, members) = {
            let mut st = self.state.lock().unwrap();
            st.voice = Some(voice.clone());
            (st.peers.iter().map(|p| p.id).filter(|id| *id != self.id).collect::<Vec<_>>(), st.voice_members.clone())
        };
        for id in others {
            self.voice_link(id).send("hi", crate::voice::JOIN);
        }
        // Those already known to be in voice: the lower id offers (the higher one waits).
        for id in members {
            self.voice_connect(&voice, id);
        }
        Ok(voice)
    }

    pub fn leave_voice(&self) {
        let Some(v) = self.state.lock().unwrap().voice.take() else { return };
        for id in self.peers().iter().map(|p| p.id).filter(|id| *id != self.id) {
            self.voice_link(id).send("bye", "");
        }
        v.stop();
    }

    pub fn voice(&self) -> Option<Arc<Voice>> {
        self.state.lock().unwrap().voice.clone()
    }

    /// A member in voice we have no voice with (its offer was not taken while it was held):
    /// asked to start it over (round 9 of the review).
    pub fn restart_voice_with(&self, id: PeerId) {
        if self.voice().is_some_and(|v| !v.has(id)) && self.voice_members().contains(&id) {
            self.voice_link(id).send("hi", crate::voice::JOIN);
        }
    }

    pub fn voice_members(&self) -> Vec<PeerId> {
        self.state.lock().unwrap().voice_members.iter().copied().collect()
    }

    /// The others in voice whose microphone (first) or sound (second) is off.
    pub fn voice_states(&self) -> HashMap<PeerId, (bool, bool)> {
        self.state.lock().unwrap().voice_states.clone()
    }

    /// Tells the others in voice whether our microphone and sound are off.
    pub fn set_voice_state(&self, mic_off: bool, sound_off: bool) {
        let members = {
            let mut st = self.state.lock().unwrap();
            if st.voice_state == (mic_off, sound_off) {
                return;
            }
            st.voice_state = (mic_off, sound_off);
            if st.voice.is_none() {
                return;
            }
            st.voice_members.iter().copied().collect::<Vec<_>>()
        };
        for id in members {
            self.send_voice_state(id);
        }
    }

    fn send_voice_state(&self, id: PeerId) {
        let (m, d) = self.state.lock().unwrap().voice_state;
        self.voice_link(id).send("state", &format!("{} {}", m as u8, d as u8));
    }

    fn voice_link(&self, id: PeerId) -> Arc<dyn Outbox> {
        let inner: Arc<dyn Outbox> = Arc::new(Tagged { inner: self.client.to_peer(id), tag: VOICE });
        if debug_voice_signal() {
            return Arc::new(Logged { inner, to: id });
        }
        inner
    }

    /// Voice with `id`: over the pair's one connection, or a connection of its own (0.3.1).
    /// The offering side decides: the one connection when it is up (and says "via"), else
    /// its own (its offer goes). It waits for that up to `VOICE_LINK_WAIT` (their version not
    /// known yet, or the one connection not up: voice is often joined right after the room,
    /// before either). The other side waits on the one connection where it has one, and
    /// follows: an offer moves it to its own, a "via" to the one connection ("novia" when it
    /// has none: the offering side then makes its own). STREAMER_DEBUG_NO_VOICE_LINK: always
    /// its own (tests).
    fn voice_connect(&self, voice: &Voice, id: PeerId) {
        let offerer = self.id < id;
        let (out, events) = (self.voice_link(id), self.events.clone());
        let chat = if self.voice_may_link() { self.chat() } else { None };
        // A 0.5 member (or one not known yet): voice only over the pair's link it proves itself
        // on, never a connection of its own (round 5 of the review, the user's call).
        let all = self.chat();
        let strict = all.as_ref().is_some_and(|c| c.strict(id) != Some(false));
        if !offerer {
            let r = match chat.and_then(|c| c.peer(id)).or_else(|| if strict { all.as_ref().and_then(|c| c.peer(id)) } else { None }) {
                Some(p) => voice.add_peer_linked(id, out, p, false),
                None if strict => {
                    eprintln!("voice: {id} is a 0.5 member (or not known yet): no voice connection of its own");
                    // Not known yet: once its chat says, a 0.4 one is asked to start the voice
                    // over (its offer meanwhile was not taken), a 0.5 one puts it on the pair's
                    // link itself ("via"). 40 s at most (round 8 of the review).
                    // One wait a member and voice (a second "hi" meanwhile made a second, and
                    // two restarts: round 9 of the review).
                    let mine = self.voice().filter(|x| std::ptr::eq(Arc::as_ptr(x), voice));
                    let key = (id, voice as *const Voice as usize);
                    if let Some(mine) = mine.filter(|_| all.as_ref().is_some_and(|c| c.strict(id).is_none()) && self.state.lock().unwrap().voice_deciding.insert(key)) {
                        let (me, wv) = (self.me.get().cloned(), Arc::downgrade(&mine));
                        let spawned = std::thread::Builder::new().name("voice-wait".into()).spawn(move || {
                            let s0 = me.clone();
                            let _done = Done(Box::new(move || {
                                if let Some(s) = s0.as_ref().and_then(|w| w.upgrade()) {
                                    s.state.lock().unwrap().voice_deciding.remove(&key);
                                }
                            }));
                            let t = Instant::now();
                            while t.elapsed() < Duration::from_secs(40) {
                                std::thread::sleep(Duration::from_millis(200));
                                let Some(s) = me.as_ref().and_then(|w| w.upgrade()) else { return };
                                let Some(v) = wv.upgrade() else { return };
                                if !s.voice().is_some_and(|x| Arc::ptr_eq(&x, &v)) || v.has(id) || !s.voice_members().contains(&id) {
                                    return;
                                }
                                match s.chat().and_then(|c| c.strict(id)) {
                                    None => continue,
                                    Some(true) => return,
                                    Some(false) => {
                                        eprintln!("voice: {id} is a 0.4 member; its voice starts over");
                                        s.voice_link(id).send("hi", crate::voice::JOIN);
                                        return;
                                    }
                                }
                            }
                        });
                        if spawned.is_err() {
                            self.state.lock().unwrap().voice_deciding.remove(&key);
                        }
                    }
                    return;
                }
                None => voice.add_peer(id, out, false),
            };
            if let Err(e) = r {
                let _ = events.send(Event::Error(format!("voice with {id}: {e}")));
            }
            return;
        }
        let Some(voice) = self.voice() else { return };
        // One decision per member at a time: a second "hi" during the wait started a second
        // one, which said "via" for a voice the first had put on its own connection (review
        // 2026-12-03).
        // Keyed by the voice too: a leave and join within the wait is a new voice, whose
        // decision must not wait for the old one's (it never came: review 2026-12-03, round 2).
        // STREAMER_DEBUG_VOICE_DECIDE_BY_ID: by the member alone (the spoiled variant, tests).
        let key = (id, if std::env::var_os("STREAMER_DEBUG_VOICE_DECIDE_BY_ID").is_some() { 0 } else { Arc::as_ptr(&voice) as usize });
        if !self.state.lock().unwrap().voice_deciding.insert(key) {
            return;
        }
        let me = self.me.get().cloned();
        let decide = move || {
            let done = || {
                if let Some(s) = me.as_ref().and_then(|w| w.upgrade()) {
                    s.state.lock().unwrap().voice_deciding.remove(&key);
                }
            };
            let peer = chat.clone().and_then(|c| {
                let t = Instant::now();
                let wait = voice_link_wait();
                while t.elapsed() < wait && (!c.settled(id) || c.peer(id).is_some_and(|p| !p.up())) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let p = c.peer(id)?;
                if p.up() || std::env::var_os("STREAMER_DEBUG_LINK_ANY").is_some() {
                    Some(p)
                } else {
                    eprintln!("voice: the one connection with {id} is not up; the voice gets its own");
                    None
                }
            });
            // Connected meanwhile (a "hi" again), or they left voice or the room during the
            // wait (nobody would remove a connection made now: review 2026-12-03): nothing to do.
            // STREAMER_DEBUG_VOICE_NO_GONE_CHECK: made anyway, as before (the spoiled variant).
            let gone = me.as_ref().and_then(|w| w.upgrade()).is_none_or(|s| !s.state.lock().unwrap().voice_members.contains(&id));
            // This voice was left meanwhile (a new one may be in): its decision is void, no
            // connection for a stopped voice and no "via" for the new one's peer.
            let stale = me.as_ref().and_then(|w| w.upgrade()).is_none_or(|s| !s.voice().is_some_and(|v| Arc::ptr_eq(&v, &voice)));
            if stale && std::env::var_os("STREAMER_DEBUG_VOICE_DECIDE_BY_ID").is_none() {
                eprintln!("voice: left during the wait for {id}; nothing made");
                done();
                return;
            }
            if voice.has(id) || (gone && std::env::var_os("STREAMER_DEBUG_VOICE_NO_GONE_CHECK").is_none()) {
                if gone && !voice.has(id) {
                    eprintln!("voice: {id} left during the wait; no connection made");
                }
                done();
                return;
            }
            // A 0.5 member (or not known yet): never its own connection; once its chat says
            // which (0.4: as before) or the pair's link is up, 40 s at most.
            if peer.is_none() {
                if let Some(c) = all.clone().filter(|c| c.strict(id) != Some(false)) {
                    // The decision stays taken until this ends (a "hi" again starts no second).
                    let (voice, out, events, me) = (voice.clone(), out.clone(), events.clone(), me.clone());
                    std::thread::spawn(move || {
                        let t = Instant::now();
                        let end = || {
                            if let Some(s) = me.as_ref().and_then(|w| w.upgrade()) {
                                s.state.lock().unwrap().voice_deciding.remove(&key);
                            }
                        };
                        loop {
                            // Left voice, they left, or this voice is not ours any more: nothing.
                            let s = me.as_ref().and_then(|w| w.upgrade());
                            let gone = s.as_ref().is_none_or(|s| !s.state.lock().unwrap().voice_members.contains(&id));
                            let stale = s.as_ref().is_none_or(|s| !s.voice().is_some_and(|v| Arc::ptr_eq(&v, &voice)));
                            drop(s);
                            if voice.has(id) || gone || stale {
                                end();
                                return;
                            }
                            let r = if c.strict(id) == Some(false) {
                                Some(voice.add_peer(id, out.clone(), true))
                            } else {
                                c.peer(id).filter(|p| p.up()).map(|p| voice.add_peer_linked(id, out.clone(), p, true).map(|_| out.send("via", "")))
                            };
                            if let Some(r) = r {
                                if let Err(e) = r {
                                    let _ = events.send(Event::Error(format!("voice with {id}: {e}")));
                                }
                                end();
                                return;
                            }
                            if t.elapsed() >= Duration::from_secs(40) {
                                eprintln!("voice: no proven pair's connection with {id} in 40 s; no voice with them");
                                end();
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    });
                    return;
                }
            }
            let own = peer.is_none();
            let r = match peer {
                Some(p) => voice.add_peer_linked(id, out.clone(), p, true).map(|_| out.send("via", "")),
                None => voice.add_peer(id, out.clone(), true),
            };
            done();
            if let Err(e) = r {
                let _ = events.send(Event::Error(format!("voice with {id}: {e}")));
            } else if own {
                if let Some(c) = chat {
                    voice_move_later(c, Arc::downgrade(&voice), id, out, events);
                }
            }
        };
        // At once when nothing is to wait for (no one connection, or it is up).
        match self.chat().filter(|_| self.voice_may_link()) {
            Some(c) if !c.settled(id) || c.peer(id).is_some_and(|p| !p.up()) => {
                std::thread::spawn(decide);
            }
            _ => decide(),
        }
    }

    /// The voice may go over one connections: not with a TURN server of its own (the one
    /// connection has none), nor in tests that say so.
    fn voice_may_link(&self) -> bool {
        std::env::var_os("STREAMER_DEBUG_NO_VOICE_LINK").is_none() && !self.voice().is_some_and(|v| v.has_turn())
    }

    fn voice_link_peer(&self, id: PeerId) -> Option<Arc<crate::link::Peer>> {
        if !self.voice_may_link() {
            return None;
        }
        self.chat().and_then(|c| c.peer(id))
    }

    fn on_voice(&self, from: PeerId, kind: &str, payload: &str) {
        if debug_voice_signal() {
            eprintln!("voice signal: from {from} {kind} (in voice: {}, known peer: {})", self.voice().is_some(), self.voice().is_some_and(|v| v.has(from)));
        }
        match kind {
            "hi" => {
                let (new, voice) = {
                    let mut st = self.state.lock().unwrap();
                    (st.voice_members.insert(from), st.voice.clone())
                };
                if new {
                    let _ = self.events.send(Event::VoiceMembers(self.voice_members()));
                }
                // Not in voice: a "hi" from someone who thinks we are (a "bye" of ours that
                // was lost) is answered with one.
                if voice.is_none() && std::env::var_os("STREAMER_DEBUG_VOICE_NO_SYNC").is_none() {
                    self.voice_link(from).send("bye", "");
                }
                if let Some(v) = voice {
                    // A fresh join from someone we have a connection with: that one is a
                    // leftover (they crashed, or it broke); start over.
                    if payload == crate::voice::JOIN && v.has(from) && std::env::var_os("STREAMER_DEBUG_VOICE_NO_SYNC").is_none() {
                        eprintln!("voice: {from} joined again, starting the connection over");
                        v.remove_peer(from);
                    }
                    if !v.has(from) {
                        // Our answer first, so it reaches them before our offer does.
                        self.voice_link(from).send("hi", "");
                        self.voice_connect(&v, from);
                    }
                    self.send_voice_state(from);
                }
            }
            "state" => {
                let mut f = payload.split(' ').map(|x| x == "1");
                let s = (f.next().unwrap_or(false), f.next().unwrap_or(false));
                let changed = self.state.lock().unwrap().voice_states.insert(from, s) != Some(s);
                if changed {
                    let _ = self.events.send(Event::VoiceMembers(self.voice_members()));
                }
            }
            "bye" => self.voice_gone(from),
            // The offering side put the voice on the one connection (`voice_connect`).
            "via" => {
                let Some(v) = self.voice() else { return };
                if v.is_linked(from) {
                    return;
                }
                if !v.has(from) {
                    // A 0.5 member (or one not known yet) whose "hi" came before its version: we
                    // made no voice with it then (never one of its own), its offering side's
                    // "via" makes it now (round 7 of the review).
                    let strict = self.chat().is_some_and(|c| c.strict(from) != Some(false));
                    let peer = if strict && self.voice_members().contains(&from) { self.chat().and_then(|c| c.peer(from)) } else { None };
                    if let Some(p) = peer {
                        eprintln!("voice: {from} put the voice on the pair's link; joined there");
                        if let Err(e) = v.add_peer_linked(from, self.voice_link(from), p, false) {
                            let _ = self.events.send(Event::Error(format!("voice with {from}: {e}")));
                        }
                    }
                    return;
                }
                match self.voice_link_peer(from) {
                    Some(p) => {
                        v.remove_peer(from);
                        if let Err(e) = v.add_peer_linked(from, self.voice_link(from), p, false) {
                            let _ = self.events.send(Event::Error(format!("voice with {from}: {e}")));
                        }
                    }
                    None => self.voice_link(from).send("novia", ""),
                }
            }
            // We said "via" and they have no one connection: a connection of its own.
            // Never to a connection of its own with a 0.5 member (or one not known yet): a server
            // could send these in its name (round 6 of the review).
            "novia" | "offer" if self.voice().is_some_and(|v| v.is_linked(from)) && self.chat().is_some_and(|c| c.strict(from) != Some(false)) => {
                eprintln!("voice: {from} is a 0.5 member: a move to a connection of its own ({kind}) is not taken");
            }
            "novia" => {
                let Some(v) = self.voice() else { return };
                if v.is_linked(from) {
                    v.remove_peer(from);
                    if let Err(e) = v.add_peer(from, self.voice_link(from), true) {
                        let _ = self.events.send(Event::Error(format!("voice with {from}: {e}")));
                    }
                }
            }
            // An offer while we wait on the one connection: they chose a connection of its own.
            "offer" if self.voice().is_some_and(|v| v.is_linked(from)) => {
                let Some(v) = self.voice() else { return };
                v.remove_peer(from);
                if let Err(e) = v.add_peer(from, self.voice_link(from), false) {
                    let _ = self.events.send(Event::Error(format!("voice with {from}: {e}")));
                    return;
                }
                v.on_message(from, kind, payload);
            }
            _ => {
                if let Some(v) = self.voice() {
                    v.on_message(from, kind, payload);
                }
            }
        }
    }

    fn voice_gone(&self, id: PeerId) {
        let (was, voice) = {
            let mut st = self.state.lock().unwrap();
            st.voice_states.remove(&id);
            (st.voice_members.remove(&id), st.voice.clone())
        };
        if let Some(v) = voice {
            v.remove_peer(id);
        }
        if was {
            let _ = self.events.send(Event::VoiceMembers(self.voice_members()));
        }
    }

    fn dispatch(&self, m: ServerMsg) {
        match m {
            ServerMsg::PeerJoined { peer } => {
                let id = peer.id;
                self.update_peer(peer);
                // Newcomers learn who is in voice from those in it.
                if self.voice().is_some() {
                    self.voice_link(id).send("hi", "");
                }
                if let Some(c) = self.chat() {
                    c.hello(id);
                }
                if self.state.lock().unwrap().away {
                    self.tell_away(id);
                }
                if self.state.lock().unwrap().in_direct {
                    self.tell_in_direct(id);
                }
                if self.state.lock().unwrap().game.is_some() {
                    self.tell_game(id);
                }
                if self.state.lock().unwrap().idle.is_some() {
                    self.tell_idle(id);
                }
            }
            ServerMsg::PeerUpdated { peer } => {
                let stopped = !peer.streaming;
                let id = peer.id;
                self.update_peer(peer);
                if stopped {
                    self.end_watch(id, "the streamer stopped", false);
                }
            }
            ServerMsg::PeerLeft { id } => {
                let peers = {
                    let mut st = self.state.lock().unwrap();
                    st.peers.retain(|p| p.id != id);
                    st.peers.clone()
                };
                let _ = self.events.send(Event::Peers(peers));
                self.end_watch(id, "the streamer left", false);
                self.host_op(HostOp::Drop { viewer: id });
                self.voice_gone(id);
                if let Some(c) = self.chat() {
                    c.gone(id);
                }
                self.state.lock().unwrap().away_peers.remove(&id);
                self.state.lock().unwrap().direct_peers.remove(&id);
                self.state.lock().unwrap().game_peers.remove(&id);
                self.state.lock().unwrap().idle_peers.remove(&id);
            }
            ServerMsg::SubscribeRequest { viewer, quality } => self.host_op(HostOp::Subscribe { viewer, quality, wait: None }),
            ServerMsg::UnsubscribeRequest { viewer } => self.host_op(HostOp::Drop { viewer }),
            ServerMsg::Signal { from, kind, payload } if no_tags() => self.host_op(HostOp::Untagged { from, kind, payload }),
            ServerMsg::Signal { from, kind, payload } => {
                if let Some(k) = kind.strip_prefix(TO_STREAMER) {
                    // In order with subscribing and unsubscribing ("via" comes before its
                    // subscribe, `watch_new`).
                    self.host_op(HostOp::Signal { from, kind: k.to_string(), payload });
                } else if let Some(k) = kind.strip_prefix(VOICE) {
                    self.on_voice(from, k, &payload);
                } else if let Some(k) = kind.strip_prefix(PUNCH) {
                    self.puncher.on_message(from, k, &payload);
                } else if let Some(k) = kind.strip_prefix(CHAT) {
                    if let Some(c) = self.chat() {
                        c.on_message(from, k, &payload);
                    }
                } else if let Some(k) = kind.strip_prefix(LINK) {
                    if let Some(c) = self.chat() {
                        c.on_unified_message(from, k, &payload);
                    }
                } else if kind.strip_prefix(AWAY) == Some("direct") {
                    let peers = {
                        let mut st = self.state.lock().unwrap();
                        let changed = if payload == "1" { st.direct_peers.insert(from) } else { st.direct_peers.remove(&from) };
                        changed.then(|| st.peers.clone())
                    };
                    if let Some(peers) = peers {
                        let _ = self.events.send(Event::Peers(peers));
                    }
                } else if kind.strip_prefix(AWAY) == Some("away") {
                    let peers = {
                        let mut st = self.state.lock().unwrap();
                        let changed = if payload == "1" { st.away_peers.insert(from) } else { st.away_peers.remove(&from) };
                        changed.then(|| st.peers.clone())
                    };
                    if let Some(peers) = peers {
                        let _ = self.events.send(Event::Peers(peers));
                    }
                } else if kind.strip_prefix(GAME) == Some("game") {
                    // A name, shortened; control characters are dropped. Empty: no game.
                    let name: String = payload.chars().filter(|c| !c.is_control()).take(GAME_NAME_MAX).collect::<String>().trim().to_string();
                    let peers = {
                        let mut st = self.state.lock().unwrap();
                        let changed = if name.is_empty() { st.game_peers.remove(&from).is_some() } else { st.game_peers.insert(from, name.clone()).as_ref() != Some(&name) };
                        changed.then(|| st.peers.clone())
                    };
                    if let Some(peers) = peers {
                        let _ = self.events.send(Event::Peers(peers));
                    }
                } else if kind.strip_prefix(IDLE) == Some("idle") {
                    let since = payload.parse::<u64>().ok().map(|s| Instant::now().checked_sub(Duration::from_secs(s.min(IDLE_MAX_SECS))).unwrap_or_else(Instant::now));
                    let peers = {
                        let mut st = self.state.lock().unwrap();
                        let was = match since {
                            Some(at) => st.idle_peers.insert(from, at),
                            None => st.idle_peers.remove(&from),
                        };
                        (was.is_some() != since.is_some()).then(|| st.peers.clone())
                    };
                    if let Some(peers) = peers {
                        let _ = self.events.send(Event::Peers(peers));
                    }
                } else if let Some(k) = kind.strip_prefix(TO_VIEWER) {
                    let w = self.state.lock().unwrap().watches.get(&from).cloned();
                    if let Some(w) = w {
                        if k == VIA {
                            match &w.peer {
                                Some(p) => {
                                    eprintln!("viewer: the stream of {from} comes over the one connection");
                                    w.viewer.via_link(p.clone());
                                }
                                None => eprintln!("viewer: {from} sends over the one connection, which we did not ask for"),
                            }
                        } else {
                            w.viewer.on_message(&w.link, &w.clock, k, &payload);
                        }
                    }
                }
            }
            ServerMsg::Error { message } => {
                let _ = self.events.send(Event::Error(message));
            }
            // The connection broke and we took our place back (see ServerClient): the room
            // may have changed meanwhile, and messages about it were lost.
            ServerMsg::Welcome { peers: others, .. } => {
                let (peers, gone_watches, renamed) = {
                    let mut st = self.state.lock().unwrap();
                    let me = st.peers.iter().find(|p| p.id == self.id).cloned();
                    // Names cleaned. An id under another name than before is someone else (a
                    // server that restarted gives ids again, or one renaming in place): all we
                    // had with it goes, and it proves itself anew (round 10 of the review).
                    let mut renamed = vec![];
                    let mut peers: Vec<PeerInfo> = others
                        .into_iter()
                        .map(|mut p| {
                            p.name = shown_name(&p.name, p.id);
                            if st.peers.iter().any(|x| x.id == p.id && x.name != p.name) {
                                renamed.push(p.id);
                            }
                            p
                        })
                        .collect();
                    peers.extend(me);
                    let live = |id: &PeerId| peers.iter().any(|p| p.id == *id && p.streaming);
                    let gone_watches: Vec<PeerId> = st.watches.keys().filter(|id| !live(id)).copied().collect();
                    st.peers = peers.clone();
                    (peers, gone_watches, renamed)
                };
                eprintln!("session: back on the server; {} watches gone meanwhile", gone_watches.len());
                for id in renamed {
                    eprintln!("session: {id} is under another name now; taken as someone new");
                    {
                        let mut st = self.state.lock().unwrap();
                        st.away_peers.remove(&id);
                        st.direct_peers.remove(&id);
                        st.game_peers.remove(&id);
                        st.idle_peers.remove(&id);
                    }
                    self.end_watch(id, "the streamer left", false);
                    self.host_op(HostOp::Drop { viewer: id });
                    self.voice_gone(id);
                    if let Some(c) = self.chat() {
                        c.gone(id);
                    }
                }
                let _ = self.events.send(Event::Peers(peers.clone()));
                for id in gone_watches {
                    self.end_watch(id, "the streamer left", false);
                }
                // Our viewers gone meanwhile: decided in order with subscribing (one being added
                // now is in the list only once that is done).
                self.host_op(HostOp::DropGone { here: peers.iter().map(|p| p.id).collect() });
                // Away or not, told again (one sent while the connection was down is lost), and
                // who left meanwhile is off the list.
                {
                    let mut st = self.state.lock().unwrap();
                    st.away_peers.retain(|id| peers.iter().any(|p| p.id == *id));
                    st.direct_peers.retain(|id| peers.iter().any(|p| p.id == *id));
                    st.game_peers.retain(|id, _| peers.iter().any(|p| p.id == *id));
                    st.idle_peers.retain(|id, _| peers.iter().any(|p| p.id == *id));
                }
                for id in peers.iter().map(|p| p.id).filter(|id| *id != self.id) {
                    self.tell_away(id);
                    self.tell_in_direct(id);
                    self.tell_game(id);
                    self.tell_idle(id);
                }
                // Chat: links with who left meanwhile go; the others hear "hi" again (a link
                // that broke meanwhile is made anew by its keepalive).
                if let Some(c) = self.chat() {
                    let here: Vec<PeerId> = peers.iter().map(|p| p.id).collect();
                    // Who left meanwhile with no link to close: what it said goes too (round 11).
                    c.keep_modes(&here);
                    for (id, _) in c.states() {
                        if !here.contains(&id) {
                            c.gone(id);
                        }
                    }
                    for id in here {
                        c.hello(id);
                    }
                }
                // Voice: who left meanwhile is gone; the others hear "hi" again, so whoever
                // joined meanwhile (their "hi" to us was lost) connects with us now, and whoever
                // left voice meanwhile answers "bye".
                if self.voice().is_some() && std::env::var_os("STREAMER_DEBUG_VOICE_NO_SYNC").is_none() {
                    let members: Vec<PeerId> = self.voice_members();
                    let here: Vec<PeerId> = peers.iter().map(|p| p.id).collect();
                    for id in members.into_iter().filter(|id| !here.contains(id)) {
                        self.voice_gone(id);
                    }
                    for id in here.into_iter().filter(|id| *id != self.id) {
                        self.voice_link(id).send("hi", "");
                    }
                }
            }
        }
    }

    fn update_peer(&self, mut peer: PeerInfo) {
        // Shown cleaned (no invisible or direction characters), and an id keeps its first name:
        // the server never renames one (a rename is a new join), and a name changed after its
        // chat proved it would show someone as another (round 9 of the review).
        peer.name = shown_name(&peer.name, peer.id);
        let peers = {
            let mut st = self.state.lock().unwrap();
            match st.peers.iter_mut().find(|p| p.id == peer.id) {
                Some(p) => {
                    if p.name != peer.name {
                        eprintln!("session: the server renamed {} in place; the first name is kept", peer.id);
                        peer.name = std::mem::take(&mut p.name);
                    }
                    *p = peer;
                }
                None => st.peers.push(peer),
            }
            st.peers.clone()
        };
        let _ = self.events.send(Event::Peers(peers));
    }

    /// Hands `op` to the "host-ops" thread (here, with STREAMER_DEBUG_HOST_OPS_INLINE, or if
    /// that thread is gone).
    fn host_op(&self, op: HostOp) {
        if host_ops_inline() {
            self.run_host_op(op);
        } else if let Err(mpsc::SendError(op)) = self.host_ops.send(op) {
            self.run_host_op(op);
        }
    }

    fn run_host_op(&self, op: HostOp) {
        match op {
            HostOp::Subscribe { viewer, quality, wait } => self.add_viewer(viewer, quality, wait),
            HostOp::Drop { viewer } => self.drop_viewer(viewer),
            HostOp::DropGone { here } => {
                let gone: Vec<PeerId> = self.state.lock().unwrap().viewers.keys().filter(|id| !here.contains(id)).copied().collect();
                if !gone.is_empty() {
                    eprintln!("session: {} viewers gone meanwhile", gone.len());
                }
                for id in gone {
                    self.drop_viewer(id);
                }
            }
            HostOp::Signal { from, kind, payload } => self.on_host_signal(from, &kind, payload),
            HostOp::Untagged { from, kind, payload } => {
                let st = self.state.lock().unwrap();
                let to_host = st.viewers.get(&from).cloned().zip(st.host.clone());
                let watch = st.watches.get(&from).cloned();
                drop(st);
                match (to_host, watch) {
                    (Some((out, host)), _) => host.on_message(from, out.as_ref(), &kind, &payload),
                    (None, Some(w)) => w.viewer.on_message(&w.link, &w.clock, &kind, &payload),
                    _ => {}
                }
            }
        }
    }

    /// A viewer's message to us as the streamer ("v/" taken off). On the "host-ops" thread.
    fn on_host_signal(&self, from: PeerId, k: &str, payload: String) {
        if k == VIA {
            // Comes before its subscribe (`watch_new`).
            self.state.lock().unwrap().via.insert(from);
        } else if k == OWN {
            self.state.lock().unwrap().via.remove(&from);
        } else {
            let st = self.state.lock().unwrap();
            if let (Some(host), Some(out)) = (st.host.clone(), st.viewers.get(&from).cloned()) {
                drop(st);
                if k == RESTART {
                    // On the host-ops thread, as subscribing and unsubscribing are: an
                    // unsubscribe cannot come while the branch is down.
                    if let Err(e) = host.restart_viewer(from, out) {
                        eprintln!("host: {e}");
                    }
                } else {
                    host.on_message(from, out.as_ref(), k, &payload);
                }
            }
        }
    }

    fn add_viewer(&self, viewer: PeerId, quality: Option<String>, wait: Option<(Instant, u64)>) {
        let Some(host) = self.host() else { return };
        // A viewer whose chat hello has not come (or a 0.5 one whose pair's link is not there
        // yet) is asked again in a while, never waited for here: this thread is every viewer's
        // (round 7 of the review). One wait a viewer; an unsubscribe ends it.
        let undecided = self.chat().is_some_and(|c| match c.strict(viewer) {
            None => true,
            Some(true) => c.peer(viewer).is_none(),
            Some(false) => false,
        });
        // A newer subscribe from the viewer, an unsubscribe, or another stream of ours ends an
        // older wait (round 8 of the review).
        let ours = Arc::as_ptr(&host) as usize;
        let (since, gen) = {
            let mut st = self.state.lock().unwrap();
            match wait {
                None => {
                    st.wait_gen += 1;
                    let g = st.wait_gen;
                    st.waiting.insert(viewer, (g, ours));
                    (Instant::now(), g)
                }
                Some((since, g)) if st.waiting.get(&viewer) == Some(&(g, ours)) => (since, g),
                Some((_, g)) => {
                    if st.waiting.get(&viewer).is_some_and(|w| w.0 == g) {
                        st.waiting.remove(&viewer);
                    }
                    return;
                }
            }
        };
        if undecided && since.elapsed() < Duration::from_secs(20) {
            let (me, q) = (self.me.get().cloned(), quality.clone());
            let spawned = std::thread::Builder::new().name("host-wait".into()).spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                if let Some(s) = me.and_then(|w| w.upgrade()) {
                    s.host_op(HostOp::Subscribe { viewer, quality: q, wait: Some((since, gen)) });
                }
            });
            if spawned.is_ok() {
                return;
            }
        }
        {
            let mut st = self.state.lock().unwrap();
            if st.waiting.get(&viewer).is_some_and(|w| w.0 == gen) {
                st.waiting.remove(&viewer);
            }
        }
        // A bad request falls back to the host's own quality.
        let want = quality.as_deref().and_then(|q| match Quality::parse_request(q, host.ceiling()) {
            Ok(w) => Some(w),
            Err(e) => {
                let _ = self.events.send(Event::Error(format!("viewer {viewer} quality {q}: {e}")));
                None
            }
        });
        let out: Arc<dyn Outbox> = Arc::new(Tagged { inner: self.client.to_peer(viewer), tag: TO_VIEWER });
        // Over the pair's one connection when the viewer asked for it ("via") and we have one
        // with them (not with a TURN server of the stream's own: the one connection has none).
        // STREAMER_DEBUG_NO_STREAM_LINK: never (the spoiled variant).
        let asked = self.state.lock().unwrap().via.remove(&viewer);
        // A 0.5 viewer (or one not known yet): only over the pair's link it proves itself on,
        // asked or not (a server could take its "via" away), never a connection of its own
        // (round 5 of the review, the user's call).
        let strict = self.chat().is_some_and(|c| c.strict(viewer) != Some(false));
        let via = if (asked && host.cfg().ice.turn.is_none() && std::env::var_os("STREAMER_DEBUG_NO_STREAM_LINK").is_none()) || strict { self.chat().and_then(|c| c.peer(viewer)) } else { None };
        if strict && via.is_none() {
            eprintln!("host: {viewer} is a 0.5 member (or not known yet) with no pair's connection: no stream to it");
            return;
        }
        let linked = via.is_some();
        match host.add_viewer(viewer, out.clone(), want, via) {
            // Our stream ended (or another started) while this waited its turn: not ours now.
            Ok(()) => {
                // Checked and kept in one step: our stream may have ended (or another
                // started) while this waited its turn; then it is not ours now.
                let ours = {
                    let mut st = self.state.lock().unwrap();
                    let ours = st.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &host));
                    if ours {
                        st.viewers.insert(viewer, out.clone());
                    }
                    ours
                };
                if !ours {
                    eprintln!("session: viewer {viewer} added to a stream that has ended; dropped");
                    host.remove_viewer(viewer);
                    return;
                }
                if linked {
                    out.send(VIA, crate::link::VERSION);
                }
                // Punch at once beside the direct try, if the NAT kinds say so (not for a
                // branch on a punched hole: `claim_viewer` leaves those).
                if let (Some(s), Some((w, _))) = (self.me_arc(), host.viewer_connection(viewer)) {
                    s.punch_for_viewer(viewer, w, false, true);
                }
                let _ = self.events.send(Event::ViewerJoined { viewer, quality: want.map(|w| w.clamp_to(host.ceiling())) });
            }
            Err(e) if host.refusal_quiet() => eprintln!("session: viewer {viewer} not added: {e}"),
            Err(e) => {
                let _ = self.events.send(Event::Error(format!("cannot add viewer {viewer}: {e}")));
            }
        }
    }

    fn drop_viewer(&self, viewer: PeerId) {
        let host = {
            let mut st = self.state.lock().unwrap();
            st.via.remove(&viewer);
            st.waiting.remove(&viewer);
            st.wait_gen += 1;
            if st.viewers.remove(&viewer).is_none() {
                return;
            }
            st.host.clone()
        };
        let t = Instant::now();
        if let Some(h) = host {
            h.remove_viewer(viewer);
        }
        let _ = self.events.send(Event::ViewerLeft { viewer, took_ms: t.elapsed().as_millis() as u64 });
    }
}

/// Runs its closure when dropped (a thread's clean-up on every way out).
struct Done(Box<dyn FnMut() + Send>);

impl Drop for Done {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// A member's name as shown: no control, invisible or direction characters, at most
/// `MAX_NAME_LEN`; one with nothing left is shown by its id (round 10 of the review).
fn shown_name(name: &str, id: PeerId) -> String {
    let n = protocol::clean_name(name, protocol::MAX_NAME_LEN);
    if n.is_empty() {
        format!("#{id}")
    } else {
        n
    }
}
