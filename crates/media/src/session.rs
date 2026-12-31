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
use crate::since::{self, Began, Times};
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
/// 0.3's chat link: only a sign that its sender is (or takes us for) an old version.
const OLD_CHAT: &str = "t/";
/// The pair's one connection (`crate::link`; made by `crate::chat`).
const LINK: &str = "m/";
/// "away 1": I am connected here but have another room open; "away 0": this one is open.
const AWAY: &str = "a/";
/// "game <name>": the game I am playing (0.4); "game" with nothing: none, or not shared here.
/// Older versions ignore it.
const GAME: &str = "g/";
/// "idle <seconds>": I am away from the computer, for that long already (0.5.1); "idle" with
/// nothing: here again. Older versions ignore it.
const IDLE: &str = "i/";
/// "member <signature>": which of the people known there the sender is, before any link
/// (`chat::Engine::sign_member`). Older versions ignore it.
const MEMBER: &str = "k/";
/// "voice <seconds> <seconds>": I am in voice for so long, and someone is; "live <seconds>": I
/// stream for so long (`crate::since`). Older versions ignore both.
const SINCE: &str = "e/";
/// The longest signature taken: 64 bytes in base64.
const MEMBER_MAX: usize = 88;
/// The longest time away that is believed.
const IDLE_MAX_SECS: u64 = 30 * 24 * 3600;
/// The longest game name taken from another member, in characters.
const GAME_NAME_MAX: usize = 80;
/// "v/via": the viewer takes the stream over the pair's one connection; "s/via": the streamer
/// sends it there. There is no other way since 0.5.5, but 0.5.4 and older 0.5 need both said.
const VIA: &str = "via";
/// "s/state", from a streamer in a browser: whether its picture comes now (`Held`).
const STATE: &str = "state";
/// Its words of an app that cannot send: no connection with the viewer, or something broke.
const NO_LINK: &str = "nolink";
const FAILED: &str = "failed";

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
    /// The relay's traffic for the month is running out, and someone here is connected over it.
    RelayLevel(protocol::relay::Level),
}

/// Prefixes every kind it sends with the sender's role.
struct Tagged {
    inner: Arc<dyn Outbox>,
    tag: &'static str,
}

impl Outbox for Tagged {
    fn send(&self, kind: &str, payload: &str) {
        self.inner.send(&format!("{}{kind}", self.tag), payload);
    }
}

/// Voice's messages to one member: all go through the server but the delay (`Session::tell_delay`).
struct VoiceOut {
    server: Tagged,
    session: std::sync::Weak<Session>,
    id: PeerId,
}

impl Outbox for VoiceOut {
    fn send(&self, kind: &str, payload: &str) {
        match self.session.upgrade() {
            Some(s) if kind == crate::voice::DELAY => s.tell_delay(self.id, payload),
            _ => self.server.send(kind, payload),
        }
    }
}

/// Why a streamer sends us nothing for now. A browser (web/src/stream.js) encodes for each viewer
/// apart and so has few; it sends by itself once it can. Apps before 0.6.5 say nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// It has as many viewers as it can.
    Many,
    /// We are connected over the relay, which takes no streams now.
    Relay,
    /// The two have no connection.
    NoLink,
    /// Its computer could not send us one more.
    Failed,
    /// Something this app does not know: a kind of stream from a newer one.
    Unknown,
}

impl Held {
    /// The payload of "s/state"; its other words ("live", "paused": a picture says so) are none.
    fn told(word: &str) -> Option<Self> {
        match word {
            "many" => Some(Self::Many),
            "relay" => Some(Self::Relay),
            NO_LINK => Some(Self::NoLink),
            FAILED => Some(Self::Failed),
            "live" | "paused" | "" => None,
            _ => Some(Self::Unknown),
        }
    }
}

/// One stream we watch.
pub struct Watch {
    pub streamer: PeerId,
    pub viewer: Arc<Viewer>,
    pub clock: HostClock,
    /// The quality last asked for ("720p30 2000"), None for the streamer's own.
    pub quality: Mutex<Option<String>>,
    /// It was changed while the server did not carry that word to the streamer.
    unsaid: AtomicBool,
    /// Why no picture comes now, by the streamer's own word; None: one comes, or is to come.
    pub held: Mutex<Option<Held>>,
    link: Arc<dyn Outbox>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    peers: Vec<PeerInfo>,
    host: Option<Arc<Host>>,
    /// Our viewers and the outboxes our host answers them through.
    viewers: HashMap<PeerId, Arc<dyn Outbox>>,
    /// Viewers whose subscribe waits for the pair's link: off the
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
    /// We were in it before.
    left_voice: bool,
    /// Other members who said they are in voice.
    voice_members: std::collections::BTreeSet<PeerId>,
    /// Members who say their part of the voice's delay over the pair's link (`tell_delay`).
    delay_by_link: std::collections::HashSet<PeerId>,
    /// Members whose voice waits for the pair's link (`voice_connect`): one wait at a time.
    voice_waiting: std::collections::HashSet<(PeerId, usize)>,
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
    /// Signs who we are for a member (`sign_members`).
    signer: Option<Arc<dyn Fn(PeerId) -> Option<String> + Send + Sync>>,
    /// What the others signed to us, not checked here.
    signed_peers: HashMap<PeerId, String>,
    /// Since when who is in voice or streams.
    times: Times,
    /// The user wants to be hidden here (`set_hide`).
    hide: bool,
    /// Since when nothing is going on here that others see (`Session::tend_hidden`).
    quiet_since: Option<Instant>,
    /// Who was here before the server went down and is not back on the new one yet: shown and
    /// linked with as before, for `GATHER`.
    awaited: std::collections::HashSet<PeerId>,
    awaited_until: Option<Instant>,
}

impl State {
    /// The others that what we send reaches: not those who may not know of us while we are hidden,
    /// nor who is not back on the server yet.
    fn reached(&self, me: PeerId) -> Vec<PeerId> {
        let Some(mine) = self.peers.iter().find(|p| p.id == me) else { return vec![] };
        self.peers.iter().filter(|p| p.id != me && p.meets(mine) && !self.awaited.contains(&p.id)).map(|p| p.id).collect()
    }

    /// What is said and seen of us here: voice, our stream, a stream we watch or are about to.
    fn active(&self) -> bool {
        self.voice.is_some() || self.host.is_some() || !self.watches.is_empty() || !self.starting.is_empty()
    }
}

/// After voice, a stream or a watch ends, who wants to be hidden stays shown this long: changing
/// the microphone ends the voice and starts it again, and the links with members who may not
/// know of a hidden one go with every hiding.
const HIDE_AFTER: Duration = Duration::from_secs(10);

/// Members of a room on a server that went down come to the new one within this: each app tries
/// every few seconds (`server_client`). Who does not has left meanwhile.
const GATHER: Duration = Duration::from_secs(60);

/// How it is with hiding in a room (`Session::hiding`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hiding {
    /// The user wants it here.
    pub wanted: bool,
    /// We are hidden now: not while in voice, streaming or watching, nor on a server that cannot.
    pub now: bool,
    /// The server can.
    pub can: bool,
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
    /// The way to the viewer changed, and what may go over it (`Host::refit_viewer`).
    Refit { viewer: PeerId },
    /// Once a second while live, in the background too (`Host::housekeeping`).
    Tend,
    /// A viewer's message to us ("v/" taken off).
    Signal { from: PeerId, kind: String, payload: String },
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
        ServerMsg::Relay { .. } => "relay".into(),
        ServerMsg::Task { .. } => "task".into(),
        ServerMsg::Created { .. } => "created".into(),
        ServerMsg::Locked { .. } => "locked".into(),
        ServerMsg::Moved { .. } => "moved".into(),
        ServerMsg::Error { .. } => "error".into(),
    }
}

/// Peer ids in a direct session (no server, beta): the one who invited and the invited.
pub const DIRECT_INVITER: PeerId = 1;
pub const DIRECT_INVITED: PeerId = 2;

/// In the error of a watch of someone whose version is too old (the UI says it its own way).
pub const OLD_VERSION: &str = "runs a version before 0.5";

/// In the error of a watch, or the reason one ended: the pair's connection goes over the relay,
/// and this server lets no streams through it.
pub const RELAY_NO_STREAM: &str = "connected over the relay, which takes no streams here";

pub struct Session {
    pub(crate) client: Arc<ServerClient>,
    /// A direct session: the server's part is played by a control connection to the one
    /// other person (`crate::direct`).
    pub direct: bool,
    pub id: PeerId,
    pub room: String,
    /// The room's display name from the server.
    pub title: Option<String>,
    state: Mutex<State>,
    events: mpsc::Sender<Event>,
    /// Held while we hide or show up (`sync_hidden`).
    hiding: Mutex<()>,
    /// Held while joining voice: two joins at once (a double click) opened two voices.
    voice_join: Mutex<()>,
    /// Punches holes to members whose direct connection failed (`crate::chat`).
    pub puncher: Arc<crate::punch::Puncher>,
    /// This session is over (`leave`, `close_keeping_place`): no links are started any more.
    left: AtomicBool,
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
        Self::join_resuming(url, room, name, title, None, false)
    }

    /// Like `join_titled`; `resume` is the place an earlier start of the app kept (it closed with
    /// no Leave: a crash, an update). That place is taken back only to leave it, then the room is
    /// joined anew. All that start had with the others ended with it, but under the same id they
    /// were not told: they held on to its links (the voice hung at "connecting"), and never said
    /// again that they are away, idle, in a direct connection or what they play, which they tell
    /// a newcomer only (2026-12-24). Every version does all that by itself for one who left and
    /// joined. `hide`: as `set_hide`, from the first moment on.
    pub fn join_resuming(url: &str, room: &str, name: &str, title: Option<&str>, resume: Option<Resume>, hide: bool) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        let (mut client, mut rx) = ServerClient::join_resuming(url, room, name, title, resume, hide)?;
        if client.resumed {
            eprintln!("session: left the place {} of an earlier start, joining anew", client.id);
            client.leave_and_wait(Duration::from_secs(1));
            (client, rx) = ServerClient::join_resuming(url, room, name, title, None, hide)?;
        }
        let (s, events) = Self::run(client, rx, room, name, false)?;
        s.state.lock().unwrap().hide = hide;
        Ok((s, events))
    }

    /// Joins a room the apps make for themselves (`protocol::service`); `pass`: the codes of our
    /// rooms on this server.
    pub fn join_service(url: &str, room: &str, name: &str, pass: Vec<String>) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        let (client, rx) = ServerClient::join_service(url, room, name, pass)?;
        Self::run(client, rx, room, name, false)
    }

    /// A session over `client`, with server messages arriving on `rx`.
    pub(crate) fn run(client: Arc<ServerClient>, rx: mpsc::Receiver<ServerMsg>, room: &str, name: &str, direct: bool) -> Result<(Arc<Self>, mpsc::Receiver<Event>), String> {
        let (tx, events) = mpsc::channel();
        let me = PeerInfo { id: client.id, name: name.into(), streaming: false, hidden: client.hidden(), meets_hidden: true, about: None };
        // Names as shown: cleaned (`shown_name`), from the first list on (round 10 of the review).
        let mut peers: Vec<PeerInfo> = client.peers.iter().cloned().map(|mut p| {
            p.name = shown_name(&p.name, p.id);
            p
        }).collect();
        peers.push(me);
        let c = client.clone();
        let puncher = crate::punch::Puncher::new(Arc::new(move |to, kind: &str, payload: &str| {
            c.to_peer(to).send(&format!("{PUNCH}{kind}"), payload);
        }));
        let (host_ops, ops) = mpsc::channel::<HostOp>();
        let s = Arc::new(Self {
            host_ops,
            puncher,
            left: AtomicBool::new(false),
            id: client.id,
            room: room.into(),
            title: client.title.clone(),
            direct,
            client,
            state: Mutex::new(State { peers: peers.clone(), ..Default::default() }),
            events: tx,
            hiding: Mutex::new(()),
            voice_join: Mutex::new(()),
            me: Default::default(),
            chat: Default::default(),
        });
        let _ = s.me.set(Arc::downgrade(&s));
        let _ = s.events.send(Event::Peers(peers));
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
        // The relay's messages go past the queue: a link being made on the "session" thread waits
        // for the login they bring (`ChatLinks::relay_ready`).
        let (queue, queued) = mpsc::channel();
        let weak = Arc::downgrade(&s);
        std::thread::Builder::new()
            .name("session-in".into())
            .spawn(move || {
                while let Ok(m) = rx.recv() {
                    match m {
                        ServerMsg::Relay { rules, login } => {
                            if let Some(s) = weak.upgrade() {
                                if let Some(level) = s.chat().and_then(|c| c.relay_told(Some(rules), login)) {
                                    let _ = s.events.send(Event::RelayLevel(level));
                                }
                            }
                        }
                        // The pairs go on without it.
                        ServerMsg::Error { message } if message == protocol::relay::UNAVAILABLE || message == protocol::relay::NOT_HERE => {
                            eprintln!("session: {message}");
                            if let Some(c) = weak.upgrade().and_then(|s| s.chat()) {
                                c.relay_refused();
                            }
                        }
                        m => {
                            if queue.send(m).is_err() {
                                return;
                            }
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let rx = queued;
        let weak = Arc::downgrade(&s);
        std::thread::Builder::new()
            .name("session".into())
            .spawn(move || {
                loop {
                    let until = weak.upgrade().and_then(|s| s.state.lock().unwrap().awaited_until);
                    let m = match until {
                        None => rx.recv().ok(),
                        Some(t) => match rx.recv_timeout(t.saturating_duration_since(Instant::now())) {
                            Ok(m) => Some(m),
                            Err(mpsc::RecvTimeoutError::Disconnected) => None,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                let Some(s) = weak.upgrade() else { return };
                                s.wait_no_more();
                                continue;
                            }
                        },
                    };
                    let Some(m) = m else { break };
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
        let (client, out) = ServerClient::local(me, vec![PeerInfo { id: other, name: shown_name(other_name, other), streaming: false, hidden: false, meets_hidden: true, about: None }]);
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
                ClientMsg::SetStreaming { streaming, about } => ServerMsg::PeerUpdated { peer: PeerInfo { id: other, name: other_name.clone(), streaming, hidden: false, meets_hidden: true, about } },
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

    /// `ServerClient::asks`.
    pub fn asks(&self) -> Option<crate::group::Another> {
        self.client.asks()
    }

    /// The connection to the server broke and is being made again.
    pub fn reconnecting(&self) -> bool {
        self.client.reconnecting.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The latest round trip to the signaling server (ms), None before one (and in a direct
    /// session, which has no server).
    pub fn server_rtt_ms(&self) -> Option<u64> {
        Some(self.client.rtt_ms.load(std::sync::atomic::Ordering::Relaxed)).filter(|v| *v > 0)
    }

    /// What a later start of the app needs to take this place back.
    pub fn resume(&self) -> Option<Resume> {
        self.client.resume.clone()
    }

    /// Closes the room's connection with no Leave (see `ServerClient::close_keeping_place`).
    pub fn close_keeping_place(&self) {
        self.left.store(true, Ordering::SeqCst);
        if let Some(c) = self.chat() {
            c.stop();
        }
        self.client.close_keeping_place();
    }

    /// Whether this session is over.
    pub fn left(&self) -> bool {
        self.left.load(Ordering::SeqCst)
    }

    /// Watching, streaming or in voice here.
    pub fn busy(&self) -> bool {
        !self.watching().is_empty() || self.host().is_some() || self.voice().is_some()
    }

    /// Leaves and waits up to `wait` until the server is told: for an app about to exit.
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

    /// `Host::housekeeping`, and what it found. On the "host-ops" thread.
    fn tend_host(&self) {
        let Some(h) = self.host() else { return };
        let found = h.housekeeping();
        for q in found.failed {
            let _ = self.events.send(Event::Error(format!("the encoder for {q} failed; who watched it gets another quality, or no stream if there is none")));
        }
        for id in found.lost {
            self.drop_viewer(id);
        }
    }

    /// Starts streaming with `cfg`. The encoder only runs while someone watches.
    /// A capture that fails for good (its window closed) ends the stream as Stop does, and
    /// `Event::LiveEnded` says why; the viewers would otherwise keep its last frame.
    pub fn start_streaming(self: &Arc<Self>, cfg: HostConfig) -> Result<Arc<Host>, String> {
        self.start_streaming_since(cfg, None)
    }

    /// `start_streaming` of a stream that was only interrupted: it goes on since `began`.
    pub fn start_streaming_since(self: &Arc<Self>, cfg: HostConfig, began: Option<since::Ms>) -> Result<Arc<Host>, String> {
        let host = Arc::new(Host::new(cfg)?);
        {
            let mut st = self.state.lock().unwrap();
            if st.host.is_some() {
                return Err("already streaming".into());
            }
            st.host = Some(host.clone());
            st.times.stream(Some(began.unwrap_or_else(since::now)));
        }
        self.sync_hidden(false);
        self.client.send(ClientMsg::SetStreaming { streaming: true, about: None });
        for id in self.others() {
            self.tell_live(id);
        }
        self.set_streaming_flag(true);
        let (s, h) = (Arc::downgrade(self), Arc::downgrade(&host));
        let spawned = std::thread::Builder::new().name("host-tend".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            // As long as this stream is ours.
            let (Some(s), Some(h)) = (s.upgrade(), h.upgrade()) else { return };
            if !s.host().is_some_and(|cur| Arc::ptr_eq(&cur, &h)) {
                return;
            }
            s.host_op(HostOp::Tend);
        });
        if let Err(e) = spawned {
            eprintln!("host: nothing looks after its layers: {e}");
        }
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
            st.times.stream(None);
            st.host.take()
        };
        self.client.send(ClientMsg::SetStreaming { streaming: false, about: None });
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
        // First: the pair may have no link while we are hidden.
        self.sync_hidden(false);
        self.watch_new(streamer, cfg, quality)
    }

    fn watch_new(self: &Arc<Self>, streamer: PeerId, cfg: ViewerConfig, quality: Option<String>) -> Result<Arc<Watch>, String> {
        let link: Arc<dyn Outbox> = Arc::new(Tagged { inner: self.client.to_peer(streamer), tag: TO_STREAMER });
        let clock = HostClock::default();
        // Over the pair's one connection only (`crate::link`): 60 s in all for their version and
        // that connection up (a link that needs a hole took 24 s).
        let Some(chat) = self.chat() else { return Err("no connections with the members here: no stream".into()) };
        let since = Instant::now();
        let peer = loop {
            if let Some(p) = chat.peer(streamer).filter(|p| p.up()) {
                break p;
            }
            if chat.is_old(streamer) {
                return Err(format!("{streamer} {OLD_VERSION}: no stream"));
            }
            if since.elapsed() >= Duration::from_secs(60) {
                return Err(format!("the pair's connection with {streamer} is not up in 60 s: no stream"));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        if !peer.allows(crate::link::Route::Video) {
            return Err(format!("{streamer}: {RELAY_NO_STREAM}"));
        }
        // Still theirs to watch after the wait (they may have stopped, or left).
        if !self.state.lock().unwrap().peers.iter().any(|x| x.id == streamer && x.streaming) {
            return Err(format!("{streamer} stopped streaming while the connection was made"));
        }
        let viewer = Arc::new(Viewer::new(cfg, clock.clone(), link.clone(), peer)?);
        viewer.start()?;
        #[cfg(windows)]
        if let (Some(win), Some(p)) = (viewer.window.clone(), self.peers().into_iter().find(|p| p.id == streamer)) {
            win.set_title(&p.name);
        }
        let w = Arc::new(Watch {
            streamer,
            viewer,
            clock,
            quality: Mutex::new(quality.clone()),
            unsaid: AtomicBool::new(false),
            held: Mutex::new(None),
            link,
            stop: Arc::new(AtomicBool::new(false)),
        });
        self.state.lock().unwrap().watches.insert(streamer, w.clone());
        // Before subscribing: a 0.5.4 streamer knows it when it adds us.
        w.link.send(VIA, crate::link::VERSION);
        self.client.send(ClientMsg::Subscribe { streamer, quality });
        // Clock sync for latency figures; also notices a closed window.
        let (weak, w2) = (Arc::downgrade(self), w.clone());
        std::thread::spawn(move || {
            // Tests only: STREAMER_DEBUG_PING_DELAY_MS: the server's ping goes that much after it
            // is stamped (an uneven way, as through a far server): a clock from it is off by half.
            let ping_delay = std::env::var("STREAMER_DEBUG_PING_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok());
            // STREAMER_DEBUG_CLOCK_VIA_SERVER: the server's pings only, each time, as before.
            let server_only = std::env::var_os("STREAMER_DEBUG_CLOCK_VIA_SERVER").is_some();
            let mut server_ping: Option<Instant> = None;
            while !w2.stop.load(Ordering::SeqCst) {
                let due = w2.clock.server_ping_due(server_ping.map(|t| t.elapsed()));
                if due {
                    server_ping = Some(Instant::now());
                }
                let stamp = w2.clock.local_ns().to_string();
                match ping_delay {
                    _ if !due => {}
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
                // server's ~400 ms): while it answers, the server carries few (`server_ping_due`).
                if !server_only {
                    if let Some(c) = weak.upgrade().and_then(|s| s.chat()) {
                        c.send_text(w2.streamer, &format!("{}{}", crate::chat::CLOCK_PING, w2.clock.local_ns()));
                    }
                }
                std::thread::sleep(crate::clock::PING_EVERY);
                // Ended meanwhile (Stop closes its window): not "window closed" now. A new watch
                // of the same streamer, started within these 200 ms, was ended by this thread.
                if w2.stop.load(Ordering::SeqCst) {
                    return;
                }
                let end = |reason: &str| {
                    if let Some(s) = weak.upgrade() {
                        // Only this watch, never a newer one of the same streamer.
                        s.end_watch_of(&w2, reason);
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
        let st = self.state.lock().unwrap();
        if let Some(w) = st.watches.get(&streamer) {
            w.link.send(crate::host::QUALITY_MSG, quality);
            if self.reconnecting() || st.awaited.contains(&streamer) {
                w.unsaid.store(true, Ordering::SeqCst);
            }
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
    /// a newer watch of the same streamer is never ended).
    fn end_watch_of(&self, w: &Arc<Watch>, reason: &str) {
        let taken = {
            let mut st = self.state.lock().unwrap();
            let mine = st.watches.get(&w.streamer).is_some_and(|x| Arc::ptr_eq(x, w));
            if mine { st.watches.remove(&w.streamer) } else { None }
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
        w.viewer.leave_link();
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
        self.left.store(true, Ordering::SeqCst);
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
            // The chat adds "m/" itself (`crate::chat`).
            crate::chat::ChatLinks::new(self.id, ice, self.puncher.clone(), move |to| client.to_peer(to))
        });
        if new {
            let up = Arc::downgrade(&chat);
            self.client.go_on_while(move || up.upgrade().is_some_and(|c| c.states().iter().any(|(_, s)| *s == crate::chat::LinkState::Open)));
            let client = self.client.clone();
            chat.use_relay(self.client.relay.clone(), move || client.send(ClientMsg::Relay));
            // Streams going when their pair's connection moves to a relay that takes none, or less.
            let me = self.me.get().cloned();
            chat.on_path(move |id, limits| {
                let Some(s) = me.as_ref().and_then(|w| w.upgrade()) else { return };
                if limits.is_none_or(|a| a.stream) {
                    s.host_op(HostOp::Refit { viewer: id });
                } else {
                    s.end_watch(id, RELAY_NO_STREAM, true);
                    s.host_op(HostOp::Drop { viewer: id });
                }
            });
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
                if let Some(ms) = text.strip_prefix(crate::chat::VOICE_DELAY) {
                    s.state.lock().unwrap().delay_by_link.insert(from);
                    if let Some(v) = s.voice() {
                        v.on_message(from, crate::voice::DELAY, ms);
                    }
                    return None;
                }
                if let Some(p) = text.strip_prefix(crate::chat::CLOCK_PONG) {
                    if let Some(w) = s.state.lock().unwrap().watches.get(&from).cloned() {
                        w.clock.on_link_pong(p);
                    }
                }
                None
            });
            for id in self.others() {
                chat.hello(id);
            }
            // Voice joined before the links (they started late: the chat's files were locked).
            if let Some(v) = self.voice() {
                for id in self.voice_members() {
                    self.voice_connect(&v, id);
                }
            }
            // Left while they were made: `leave` found none to stop.
            if self.left() {
                chat.stop();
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
            st.reached(self.id)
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
            st.reached(self.id)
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
            st.reached(self.id)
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
            st.reached(self.id)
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

    /// Tells the others who we are, whoever joins later too: `sign(to)` gives the signature.
    pub fn sign_members(&self, sign: impl Fn(PeerId) -> Option<String> + Send + Sync + 'static) {
        let others = {
            let mut st = self.state.lock().unwrap();
            st.signer = Some(Arc::new(sign));
            st.reached(self.id)
        };
        for id in others {
            self.tell_member(id);
        }
    }

    fn tell_member(&self, id: PeerId) {
        // Signed outside the lock.
        let signer = self.state.lock().unwrap().signer.clone();
        if let Some(sig) = signer.and_then(|sign| sign(id)) {
            self.client.to_peer(id).send(&format!("{MEMBER}member"), &sig);
        }
    }

    fn others(&self) -> Vec<PeerId> {
        self.state.lock().unwrap().reached(self.id)
    }

    /// The user wants to be hidden here or not (`protocol::PeerInfo::hidden`). It holds while
    /// nothing goes on here that others see: in voice, streaming or watching we are shown.
    /// Blocks while links close: not for the UI's thread.
    pub fn set_hide(&self, on: bool) {
        self.state.lock().unwrap().hide = on;
        self.sync_hidden(true);
    }

    pub fn hiding(&self) -> Hiding {
        Hiding { wanted: self.state.lock().unwrap().hide, now: self.client.hidden(), can: self.client.can_hide.load(Ordering::SeqCst) }
    }

    /// Hides us again a while after what we were shown for ended (`HIDE_AFTER`). Every second or so.
    pub fn tend_hidden(&self) {
        let quiet = {
            let mut st = self.state.lock().unwrap();
            if st.active() {
                st.quiet_since = None;
                return;
            }
            st.quiet_since.get_or_insert_with(Instant::now).elapsed() >= HIDE_AFTER
        };
        self.sync_hidden(quiet);
    }

    /// Makes it so on the server: shown at once when we must be, hidden only if `hide_now`.
    fn sync_hidden(&self, hide_now: bool) {
        // One at a time, and each looks at what goes on once it is its turn: who starts voice
        // while we hide shows us again right after.
        let _one = self.hiding.lock().unwrap_or_else(|e| e.into_inner());
        let hidden = {
            let mut st = self.state.lock().unwrap();
            if st.active() {
                // Also when it ends before the next look (`tend_hidden`).
                st.quiet_since = None;
            }
            let want = st.hide && !st.active() && self.client.can_hide.load(Ordering::SeqCst);
            if want == self.client.hidden() || want && !hide_now {
                return;
            }
            if let Some(me) = st.peers.iter_mut().find(|p| p.id == self.id) {
                me.hidden = want;
            }
            want
        };
        eprintln!("session: {} in {}", if hidden { "hidden" } else { "shown again" }, self.room);
        self.client.set_hidden(hidden);
        let peers = self.peers();
        // To an app that knows of no hidden members we have just left, or come.
        for id in peers.iter().filter(|p| p.id != self.id && !p.meets_hidden).map(|p| p.id) {
            if hidden {
                self.forget(id);
            } else {
                self.greet(id);
            }
        }
        let _ = self.events.send(Event::Peers(peers));
    }

    /// What we had with `id` ends: they left, or may not know of us from now on.
    fn forget(&self, id: PeerId) {
        self.voice_gone(id);
        if let Some(c) = self.chat() {
            c.gone(id);
        }
        let mut st = self.state.lock().unwrap();
        st.delay_by_link.remove(&id);
        st.away_peers.remove(&id);
        st.direct_peers.remove(&id);
        st.game_peers.remove(&id);
        st.idle_peers.remove(&id);
        st.signed_peers.remove(&id);
    }

    /// Tells `id`, who has just come to know of us, all that members are told, and starts the link.
    fn greet(&self, id: PeerId) {
        // Newcomers learn who is in voice from those in it.
        if self.voice().is_some() {
            self.tell_voice(id, "");
        }
        self.tell_live(id);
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
        self.tell_member(id);
    }

    fn tell_live(&self, id: PeerId) {
        let said = self.state.lock().unwrap().times.say_stream(since::now());
        if let Some(said) = said {
            self.client.to_peer(id).send(&format!("{SINCE}live"), &said);
        }
    }

    /// Tells `id` that we are in voice, for how long, and what is off.
    fn tell_voice(&self, id: PeerId, how: &str) {
        self.voice_link(id).send("hi", how);
        self.send_voice_state(id);
        let said = self.state.lock().unwrap().times.say_voice(since::now());
        if let Some(said) = said {
            self.client.to_peer(id).send(&format!("{SINCE}voice"), &said);
        }
    }

    /// Since when we are in voice here, to go on from there (`join_voice_since`).
    pub fn voice_began(&self) -> Option<Began> {
        self.state.lock().unwrap().times.began()
    }

    /// Since when `id` is in voice, we too; None: not in it, or not known.
    pub fn voice_since(&self, id: PeerId) -> Option<since::Ms> {
        let st = self.state.lock().unwrap();
        if id == self.id { st.times.began().map(|b| b.mine) } else { st.times.voice_of(id) }
    }

    /// Since when there is someone in voice.
    pub fn room_voice_since(&self) -> Option<since::Ms> {
        self.state.lock().unwrap().times.room()
    }

    /// Since when `id` streams, we too.
    pub fn live_since(&self, id: PeerId) -> Option<since::Ms> {
        let st = self.state.lock().unwrap();
        if id == self.id { st.times.my_stream() } else { st.times.stream_of(id) }
    }

    /// What the others signed to say who they are, to be checked (`chat::Engine::signed_member`).
    pub fn signed_peers(&self) -> HashMap<PeerId, String> {
        self.state.lock().unwrap().signed_peers.clone()
    }

    /// Members who have another room open.
    pub fn away_peers(&self) -> std::collections::HashSet<PeerId> {
        self.state.lock().unwrap().away_peers.clone()
    }

    /// Joins the room's voice chat: everyone else in it connects with us.
    pub fn join_voice(&self, cfg: VoiceConfig) -> Result<Arc<Voice>, String> {
        self.join_voice_since(cfg, None)
    }

    /// `join_voice` after a voice that was only interrupted: it goes on since `began`.
    pub fn join_voice_since(&self, cfg: VoiceConfig, began: Option<Began>) -> Result<Arc<Voice>, String> {
        let _one = self.voice_join.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = self.voice() {
            return Ok(v);
        }
        let voice = Voice::new(cfg)?;
        let events = self.events.clone();
        voice.on_mic_error(move |e| {
            let _ = events.send(Event::Error(format!("microphone: {e}")));
        });
        {
            let mut st = self.state.lock().unwrap();
            st.voice = Some(voice.clone());
            st.times.joined(began, since::now());
        }
        // Before anyone is told: some may not know of us yet.
        self.sync_hidden(false);
        let (others, members) = {
            let st = self.state.lock().unwrap();
            (st.reached(self.id), st.voice_members.clone())
        };
        for id in others {
            self.tell_voice(id, crate::voice::JOIN);
        }
        // Those already known to be in voice (see `voice_connect`).
        for id in members {
            self.voice_connect(&voice, id);
        }
        Ok(voice)
    }

    pub fn leave_voice(&self) {
        let v = {
            let mut st = self.state.lock().unwrap();
            let Some(v) = st.voice.take() else { return };
            st.left_voice = true;
            st.times.left();
            v
        };
        for id in self.others() {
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

    /// Tells everyone here, in voice or not, whether our microphone and sound are off: who is
    /// not in voice sees it in the list too.
    pub fn set_voice_state(&self, mic_off: bool, sound_off: bool) {
        {
            let mut st = self.state.lock().unwrap();
            if st.voice_state == (mic_off, sound_off) {
                return;
            }
            st.voice_state = (mic_off, sound_off);
            if st.voice.is_none() {
                return;
            }
        }
        for id in self.others() {
            self.send_voice_state(id);
        }
    }

    fn send_voice_state(&self, id: PeerId) {
        let (m, d) = self.state.lock().unwrap().voice_state;
        self.voice_link(id).send("state", &format!("{} {}", m as u8, d as u8));
    }

    fn voice_link(&self, id: PeerId) -> Arc<dyn Outbox> {
        Arc::new(VoiceOut { server: Tagged { inner: self.client.to_peer(id), tag: VOICE }, session: self.me.get().cloned().unwrap_or_default(), id })
    }

    /// Our part of the voice's delay, over the pair's own link. Through the server only until `id`
    /// says theirs over the link too: versions before that listen for it there. A browser shows none.
    fn tell_delay(&self, id: PeerId, ms: &str) {
        if let Some(c) = self.chat() {
            if c.is_page(id) {
                return;
            }
            c.send_text(id, &format!("{}{ms}", crate::chat::VOICE_DELAY));
        }
        if !self.state.lock().unwrap().delay_by_link.contains(&id) {
            self.client.to_peer(id).send(&format!("{VOICE}{}", crate::voice::DELAY), ms);
        }
    }

    /// Voice with `id` over the pair's one connection. The lower id starts it once that is up,
    /// and says "via"; the other side joins as soon as it knows the connection. It waits for
    /// that too: a "via" that came before the connection is known here is not said again (the
    /// voice hung at "connecting", 2026-12-24).
    fn voice_connect(&self, voice: &Voice, id: PeerId) {
        let Some(chat) = self.chat() else {
            eprintln!("voice: no connections with the members here; none with {id}");
            return;
        };
        let starts = self.id < id;
        let Some(voice) = self.voice().filter(|v| std::ptr::eq(Arc::as_ptr(v), voice)) else { return };
        // One wait per member at a time (a second "hi" meanwhile). Keyed by the voice too: a
        // leave and join within the wait is a new voice, whose wait must not be refused for the
        // old one's (it never came: review 2026-12-03, round 2).
        let key = (id, Arc::as_ptr(&voice) as usize);
        if !self.state.lock().unwrap().voice_waiting.insert(key) {
            return;
        }
        let Some(me) = self.me.get().cloned() else { return };
        let voice = Arc::downgrade(&voice);
        // True: over (made, or nothing to make any more).
        let step = move |s: &Session| {
            // Connected meanwhile, or this voice was left (a new one may be in), or they left
            // voice or the room: nothing to make (nobody would remove it: review 2026-12-03).
            let Some(v) = voice.upgrade().filter(|v| s.voice().is_some_and(|x| Arc::ptr_eq(&x, v))) else { return true };
            if v.has(id) || !s.state.lock().unwrap().voice_members.contains(&id) {
                return true;
            }
            let Some(p) = chat.peer(id).filter(|p| !starts || p.up()) else { return false };
            if s.voice_add(&v, id, p) && starts {
                s.voice_link(id).send("via", "");
            }
            true
        };
        let end = move |s: &Session| {
            s.state.lock().unwrap().voice_waiting.remove(&key);
        };
        if step(self) {
            end(self);
            return;
        }
        let spawned = std::thread::Builder::new().name("voice-wait".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(50));
            let Some(s) = me.upgrade() else { return };
            if step(&s) {
                end(&s);
                return;
            }
        });
        if spawned.is_err() {
            self.state.lock().unwrap().voice_waiting.remove(&key);
        }
    }

    /// Voice with `id` over `pair`; false (and told) if it cannot be made.
    fn voice_add(&self, voice: &Voice, id: PeerId, pair: Arc<crate::link::Peer>) -> bool {
        match voice.add_peer(id, self.voice_link(id), pair) {
            Ok(()) => true,
            Err(e) => {
                let _ = self.events.send(Event::Error(format!("voice with {id}: {e}")));
                false
            }
        }
    }

    fn on_voice(&self, from: PeerId, kind: &str, payload: &str) {
        match kind {
            "hi" => {
                let (new, voice) = {
                    let mut st = self.state.lock().unwrap();
                    st.times.entered(from, payload == crate::voice::JOIN, since::now());
                    (st.voice_members.insert(from), st.voice.clone())
                };
                if new {
                    let _ = self.events.send(Event::VoiceMembers(self.voice_members()));
                }
                // Not in voice: a "hi" from someone who thinks we are (a "bye" of ours that
                // was lost) is answered with one.
                if voice.is_none() {
                    self.voice_link(from).send("bye", "");
                }
                if let Some(v) = voice {
                    // A fresh join from someone we have a connection with: that one is a
                    // leftover (they crashed, or it broke); start over.
                    if payload == crate::voice::JOIN && v.has(from) {
                        eprintln!("voice: {from} joined again, starting the connection over");
                        v.remove_peer(from);
                    }
                    if !v.has(from) {
                        // Our answer first, so it reaches them before our "via" does.
                        self.tell_voice(from, "");
                        self.voice_connect(&v, from);
                    } else {
                        self.send_voice_state(from);
                    }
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
            // They put the voice on the pair's connection (`voice_connect`). Not known here when
            // their "hi" came: joined now.
            "via" => {
                let (Some(v), Some(c)) = (self.voice(), self.chat()) else { return };
                if !v.has(from) && self.voice_members().contains(&from) {
                    if let Some(p) = c.peer(from) {
                        eprintln!("voice: {from} put the voice on the pair's link; joined there");
                        self.voice_add(&v, from, p);
                    }
                }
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
            st.times.gone(id);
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
                let streams = peer.streaming;
                let awaited = {
                    let mut st = self.state.lock().unwrap();
                    st.awaited.remove(&id)
                };
                self.update_peer(peer);
                // Back on the server after it went down, as someone we never stopped talking to.
                if awaited && !streams {
                    self.end_watch(id, "the streamer stopped", false);
                }
                if self.others().contains(&id) {
                    if awaited {
                        self.meet_again(&[id]);
                    } else {
                        self.greet(id);
                    }
                }
            }
            ServerMsg::PeerUpdated { peer } => {
                let stopped = !peer.streaming;
                let id = peer.id;
                let before = self.others().contains(&id);
                self.update_peer(peer);
                // Their app was updated in place, or so the server says.
                if !before && self.others().contains(&id) {
                    self.greet(id);
                }
                if stopped {
                    self.end_watch(id, "the streamer stopped", false);
                }
            }
            ServerMsg::PeerLeft { id } => {
                let peers = {
                    let mut st = self.state.lock().unwrap();
                    st.peers.retain(|p| p.id != id);
                    st.awaited.remove(&id);
                    st.peers.clone()
                };
                let _ = self.events.send(Event::Peers(peers));
                self.end_watch(id, "the streamer left", false);
                self.host_op(HostOp::Drop { viewer: id });
                self.forget(id);
                self.state.lock().unwrap().times.streams(id, false, true, since::now());
            }
            ServerMsg::SubscribeRequest { viewer, quality } => self.host_op(HostOp::Subscribe { viewer, quality, wait: None }),
            ServerMsg::UnsubscribeRequest { viewer } => self.host_op(HostOp::Drop { viewer }),
            // On its way as we hid from them: what we had with them is over (`forget`).
            ServerMsg::Signal { from, .. } if self.client.hidden() && !self.others().contains(&from) => {}
            ServerMsg::Signal { from, kind, payload } => {
                if let Some(k) = kind.strip_prefix(TO_STREAMER) {
                    // In order with subscribing and unsubscribing.
                    self.host_op(HostOp::Signal { from, kind: k.to_string(), payload });
                } else if let Some(k) = kind.strip_prefix(VOICE) {
                    self.on_voice(from, k, &payload);
                } else if let Some(k) = kind.strip_prefix(PUNCH) {
                    self.puncher.on_message(from, k, &payload);
                } else if let Some(k) = kind.strip_prefix(LINK) {
                    if let Some(c) = self.chat() {
                        c.on_message(from, k, &payload);
                    }
                } else if kind.starts_with(OLD_CHAT) {
                    if let Some(c) = self.chat() {
                        c.on_old_message(from);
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
                } else if kind.strip_prefix(MEMBER) == Some("member") {
                    let peers = {
                        let mut st = self.state.lock().unwrap();
                        let changed = payload.len() <= MEMBER_MAX && st.signed_peers.insert(from, payload.clone()).as_ref() != Some(&payload);
                        changed.then(|| st.peers.clone())
                    };
                    if let Some(peers) = peers {
                        let _ = self.events.send(Event::Peers(peers));
                    }
                } else if kind.strip_prefix(SINCE) == Some("voice") {
                    self.state.lock().unwrap().times.told_voice(from, &payload, since::now());
                } else if kind.strip_prefix(SINCE) == Some("live") {
                    let mut st = self.state.lock().unwrap();
                    if st.peers.iter().any(|p| p.id == from && p.streaming) {
                        st.times.told_stream(from, &payload, since::now());
                    }
                } else if let Some(k) = kind.strip_prefix(TO_VIEWER) {
                    let w = self.state.lock().unwrap().watches.get(&from).cloned();
                    if let Some(w) = w {
                        if k == VIA {
                            eprintln!("viewer: the stream of {from} comes over the one connection");
                            *w.held.lock().unwrap() = None;
                        } else if k == STATE {
                            let held = Held::told(&payload);
                            if std::mem::replace(&mut *w.held.lock().unwrap(), held) != held {
                                eprintln!("viewer: the stream of {from}: {}", held.map_or("goes on".into(), |h| format!("held back ({h:?})")));
                            }
                        } else {
                            w.viewer.on_message(&w.clock, k, &payload);
                        }
                    }
                }
            }
            // Taken before the queue (`run`).
            ServerMsg::Relay { .. } | ServerMsg::Task { .. } | ServerMsg::Created { .. } | ServerMsg::Locked { .. } | ServerMsg::Moved { .. } => {}
            ServerMsg::Error { message } => match protocol::is_no_peer(&message) {
                // Something of ours was still on its way to someone who just left (a link being
                // made anew to a phone whose app was closed, mostly): no news for the person. A
                // stream of theirs asked for in that moment ends as it does when they leave.
                // Not back on the server yet: the link with them carries what we have with them.
                Some(id) if self.state.lock().unwrap().awaited.contains(&id) => {}
                Some(id) => {
                    eprintln!("session: {message}");
                    self.end_watch(id, "the streamer left", false);
                }
                None => {
                    let _ = self.events.send(Event::Error(message));
                }
            },
            // The connection broke and we took our place back (see ServerClient): the room
            // may have changed meanwhile, and messages about it were lost.
            ServerMsg::Welcome { peers: others, relay, can_hide, restored, .. } => {
                // Another server, one that cannot hide us: we are seen, and say so.
                if !can_hide {
                    self.client.set_hidden_lost();
                }
                if let Some(c) = self.chat() {
                    c.relay_told(relay, None);
                }
                let (peers, gone_watches, renamed) = {
                    let mut st = self.state.lock().unwrap();
                    let me = st.peers.iter().find(|p| p.id == self.id).cloned().map(|p| PeerInfo { hidden: self.client.hidden(), ..p });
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
                    // A server that went down knows only who is back already: the others are on
                    // their way too, and what we have with them goes on meanwhile. (Again broken
                    // before all were back: only those waited for then.)
                    let mut awaited = std::collections::HashSet::new();
                    for p in &st.peers {
                        if (restored || st.awaited.contains(&p.id)) && !peers.iter().any(|x| x.id == p.id) {
                            awaited.insert(p.id);
                            peers.push(p.clone());
                        }
                    }
                    if restored {
                        eprintln!("session: the server went down; {} members are still to come back", awaited.len());
                    }
                    st.awaited_until = (!awaited.is_empty()).then(|| Instant::now() + GATHER);
                    st.awaited = awaited;
                    let live = |id: &PeerId| peers.iter().any(|p| p.id == *id && p.streaming);
                    let gone_watches: Vec<PeerId> = st.watches.keys().filter(|id| !live(id)).copied().collect();
                    let was = std::mem::replace(&mut st.peers, peers.clone());
                    for p in was.iter().chain(&peers).filter(|p| p.id != self.id) {
                        let of = |all: &[PeerInfo]| all.iter().any(|x| x.id == p.id && x.name == p.name && x.streaming);
                        st.times.streams(p.id, of(&peers), of(&was), since::now());
                    }
                    (peers, gone_watches, renamed)
                };
                eprintln!("session: back on the server; {} watches gone meanwhile", gone_watches.len());
                for id in renamed {
                    eprintln!("session: {id} is under another name now; taken as someone new");
                    self.end_watch(id, "the streamer left", false);
                    self.host_op(HostOp::Drop { viewer: id });
                    self.forget(id);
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
                    st.signed_peers.retain(|id, _| peers.iter().any(|p| p.id == *id));
                }
                // Chat and voice: what we had with who left meanwhile goes.
                let here: Vec<PeerId> = peers.iter().map(|p| p.id).collect();
                if let Some(c) = self.chat() {
                    c.keep(&here);
                }
                for id in self.voice_members().into_iter().filter(|id| !here.contains(id)) {
                    self.voice_gone(id);
                }
                self.meet_again(&self.others());
            }
        }
    }

    /// The server carries messages between us and `ids` again: what was lost meanwhile is told anew.
    fn meet_again(&self, ids: &[PeerId]) {
        for id in ids.iter().copied() {
            self.tell_away(id);
            self.tell_in_direct(id);
            self.tell_game(id);
            self.tell_idle(id);
            self.tell_member(id);
            self.tell_live(id);
        }
        // Chat: they hear "hi" again. A link that was being made is looked after
        // (`ChatLinks::back`), one that broke meanwhile is made anew by its keepalive.
        if let Some(c) = self.chat() {
            c.back(ids);
        }
        // Voice: they hear "hi" again, so whoever joined meanwhile (their "hi" to us was lost)
        // connects with us now, and whoever left voice meanwhile answers "bye".
        if self.voice().is_some() {
            for id in ids.iter().copied() {
                self.tell_voice(id, "");
            }
        } else if self.state.lock().unwrap().left_voice {
            // Who is not in voice says no "hi", and would show us in it for good.
            for id in ids.iter().copied() {
                self.voice_link(id).send("bye", "");
            }
        }
        // The stream we watch goes on by itself, but a server that went down knows nothing of it,
        // and it may be another one by now. One that knows passes over a second word.
        let watched: Vec<_> = self.state.lock().unwrap().watches.values().filter(|w| ids.contains(&w.streamer)).cloned().collect();
        for w in watched {
            let quality = w.quality.lock().unwrap().clone();
            self.client.send(ClientMsg::Subscribe { streamer: w.streamer, quality: quality.clone() });
            // One who has us as a viewer still passes over that.
            if let Some(q) = quality.filter(|_| w.unsaid.swap(false, Ordering::SeqCst)) {
                w.link.send(crate::host::QUALITY_MSG, &q);
            }
        }
    }

    /// `GATHER` is over: who is not back has left.
    fn wait_no_more(&self) {
        let gone: Vec<PeerId> = {
            let mut st = self.state.lock().unwrap();
            // Down again: nobody can come back.
            if self.client.reconnecting.load(Ordering::SeqCst) {
                st.awaited_until = Some(Instant::now() + GATHER);
                return;
            }
            st.awaited_until = None;
            st.awaited.iter().copied().collect()
        };
        for id in gone {
            eprintln!("session: {id} did not come back to the server");
            self.dispatch(ServerMsg::PeerLeft { id });
        }
    }

    fn update_peer(&self, mut peer: PeerInfo) {
        // Shown cleaned (no invisible or direction characters), and an id keeps its first name:
        // the server never renames one (a rename is a new join), and a name changed after its
        // chat proved it would show someone as another (round 9 of the review).
        peer.name = shown_name(&peer.name, peer.id);
        let peers = {
            let mut st = self.state.lock().unwrap();
            let was = st.peers.iter().any(|p| p.id == peer.id && p.streaming);
            st.times.streams(peer.id, peer.streaming, was, since::now());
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
            HostOp::Refit { viewer } => {
                if let Some(h) = self.host() {
                    h.refit_viewer(viewer);
                }
            }
            HostOp::Tend => self.tend_host(),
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
        }
    }

    /// A viewer's message to us as the streamer ("v/" taken off). On the "host-ops" thread.
    fn on_host_signal(&self, from: PeerId, k: &str, payload: String) {
        // (A viewer says "via" before its subscribe: nothing to do, see `VIA`.)
        if k == VIA {
            return;
        }
        let st = self.state.lock().unwrap();
        if let (Some(host), Some(out)) = (st.host.clone(), st.viewers.get(&from).cloned()) {
            drop(st);
            host.on_message(from, out.as_ref(), k, &payload);
        }
    }

    fn add_viewer(&self, viewer: PeerId, quality: Option<String>, wait: Option<(Instant, u64)>) {
        let Some(host) = self.host() else { return };
        // The pair's one connection carries the stream (a viewer's media waits there until it
        // proved itself: `link::Peer::proven`). One not known yet is asked for again in a while,
        // never waited for here: this thread is every viewer's (round 7 of the review). One wait
        // a viewer; an unsubscribe ends it.
        let peer = self.chat().and_then(|c| c.peer(viewer));
        // One moving off a relay that takes no streams is asked again too: they may know of the
        // direct way before we do.
        let undecided = match &peer {
            Some(p) => !p.allows(crate::link::Route::Video),
            None => self.chat().is_some_and(|c| !c.is_old(viewer)),
        };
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
        let Some(peer) = peer else {
            eprintln!("host: no pair's connection with {viewer}: no stream to it");
            out.send(STATE, NO_LINK);
            return;
        };
        if !peer.allows(crate::link::Route::Video) {
            eprintln!("host: {viewer}: {RELAY_NO_STREAM}");
            out.send(STATE, "relay");
            return;
        }
        let quality = want.map(|w| host.quality_for(Some(w), &peer));
        match host.add_viewer(viewer, want, peer) {
            Ok(()) => {
                // Checked and kept in one step: our stream may have ended (or another
                // started) while this waited its turn; then it is not ours now.
                let (ours, new) = {
                    let mut st = self.state.lock().unwrap();
                    let ours = st.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &host));
                    (ours, ours && st.viewers.insert(viewer, out.clone()).is_none())
                };
                if !ours {
                    eprintln!("session: viewer {viewer} added to a stream that has ended; dropped");
                    host.remove_viewer(viewer);
                    return;
                }
                out.send(VIA, crate::link::VERSION);
                // Asked again by one who gets it: the server went down meanwhile.
                if new {
                    let _ = self.events.send(Event::ViewerJoined { viewer, quality });
                }
            }
            Err(e) if host.refusal_quiet() => eprintln!("session: viewer {viewer} not added: {e}"),
            Err(e) => {
                out.send(STATE, FAILED);
                let _ = self.events.send(Event::Error(format!("cannot add viewer {viewer}: {e}")));
            }
        }
    }

    fn drop_viewer(&self, viewer: PeerId) {
        let host = {
            let mut st = self.state.lock().unwrap();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Our phone leaves while a link to it is still being made: the server's answer to the last
    /// of it is not shown, and what is really wrong is.
    #[test]
    fn a_message_to_who_just_left_is_no_error_to_show() {
        let phone = PeerInfo { id: 2, name: "Ann".into(), streaming: false, hidden: false, meets_hidden: true, about: None };
        let (client, _out) = ServerClient::local(1, vec![phone]);
        let (server, rx) = mpsc::channel();
        let (_s, events) = Session::run(client, rx, "room", "Ann", false).unwrap();
        server.send(ServerMsg::PeerLeft { id: 2 }).unwrap();
        for message in [protocol::no_peer(2), "payload too large".into()] {
            server.send(ServerMsg::Error { message }).unwrap();
        }
        let mut errors = vec![];
        while errors.last().is_none_or(|e| e != "payload too large") {
            if let Event::Error(e) = events.recv_timeout(Duration::from_secs(5)).unwrap() {
                errors.push(e);
            }
        }
        assert_eq!(errors, ["payload too large"]);
    }

    /// The words are those of web/src/stream.js (`relet`).
    #[test]
    fn a_streamer_says_why_no_picture_comes() {
        assert_eq!(["many", "relay", NO_LINK, FAILED, "for friends", "live", "paused", ""].map(Held::told), [Some(Held::Many), Some(Held::Relay), Some(Held::NoLink), Some(Held::Failed), Some(Held::Unknown), None, None, None]);
    }

    /// A friend on this version and one on 0.5.4, both in voice and one streaming before we came.
    #[test]
    fn times_are_taken_from_who_tells_them() {
        let peer = |id, streaming| PeerInfo { id, name: format!("P{id}"), streaming, hidden: false, meets_hidden: true, about: None };
        let (client, _out) = ServerClient::local(1, vec![peer(2, true), peer(3, true)]);
        let (server, rx) = mpsc::channel();
        let (s, _events) = Session::run(client, rx, "room", "Ann", false).unwrap();
        let say = |from, kind: &str, payload: &str| server.send(ServerMsg::Signal { from, kind: kind.into(), payload: payload.into() }).unwrap();
        say(3, "c/hi", "");
        say(2, "c/hi", "");
        say(2, "e/voice", "600 7500");
        say(2, "e/live", "300");
        say(3, "c/state", "1 0");
        let wait = Instant::now();
        while s.voice_states().is_empty() {
            assert!(wait.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        let mins = |at: Option<since::Ms>| at.map(|at| (since::now() - at) / 60_000);
        assert_eq!((mins(s.voice_since(2)), mins(s.voice_since(3)), mins(s.room_voice_since())), (Some(10), None, Some(125)));
        assert_eq!((mins(s.live_since(2)), mins(s.live_since(3))), (Some(5), None));
        server.send(ServerMsg::PeerUpdated { peer: peer(3, false) }).unwrap();
        server.send(ServerMsg::PeerUpdated { peer: peer(3, true) }).unwrap();
        server.send(ServerMsg::PeerLeft { id: 2 }).unwrap();
        let wait = Instant::now();
        while s.peers().len() > 2 || s.live_since(2).is_some() {
            assert!(wait.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((mins(s.live_since(3)), s.voice_since(2)), (Some(0), None), "its stream began while we were here");
    }

    /// One on a phone who only looks at who is in voice, and one in voice.
    #[test]
    fn who_is_not_in_voice_is_told_what_is_off_too() {
        gst::init().unwrap();
        let peer = |id| PeerInfo { id, name: format!("P{id}"), streaming: false, hidden: false, meets_hidden: true, about: None };
        let (client, out) = ServerClient::local(1, vec![peer(2), peer(3)]);
        let (_server, rx) = mpsc::channel();
        let (s, _events) = Session::run(client, rx, "room", "Ann", false).unwrap();
        let states = || {
            let mut said = vec![];
            while let Ok(m) = out.try_recv() {
                if let ClientMsg::Signal { to, kind, payload } = m {
                    if kind == "c/state" {
                        said.push((to, payload));
                    }
                }
            }
            said.sort();
            said
        };
        s.set_voice_state(true, false);
        assert!(states().is_empty(), "not in voice, nothing is said of it");
        let cfg = VoiceConfig {
            test_tone: Some(440.0),
            silent: true,
            dsp: crate::voice::DspConfig { echo_cancel: false, deepfilter: false, ..Default::default() },
            mic_off: true,
            ..Default::default()
        };
        s.join_voice(cfg).unwrap();
        let both = |said: &str| [(2, said.to_string()), (3, said.to_string())];
        assert_eq!(states(), both("1 0"), "with the word that we are in voice");
        s.set_voice_state(true, true);
        assert_eq!(states(), both("1 1"), "and when it changes");
        s.leave_voice();
    }

    /// A friend whose app knows of hidden members and one on 0.5.4 (`protocol::PeerInfo`).
    #[test]
    fn a_hidden_one_is_gone_for_older_apps_and_shown_while_doing_something() {
        let peer = |id, meets_hidden| PeerInfo { id, name: format!("P{id}"), streaming: false, hidden: false, meets_hidden, about: None };
        let (client, out) = ServerClient::local(1, vec![peer(2, true), peer(3, false)]);
        client.can_hide.store(true, Ordering::SeqCst);
        let (server, rx) = mpsc::channel();
        let (s, _events) = Session::run(client, rx, "room", "Ann", false).unwrap();
        // What went out until now: whether we are hidden, and who got something.
        let sent = || {
            let (mut hidden, mut to) = (vec![], std::collections::BTreeSet::new());
            while let Ok(m) = out.try_recv() {
                match m {
                    ClientMsg::SetHidden { hidden: h } => hidden.push(h),
                    ClientMsg::Signal { to: id, .. } => drop(to.insert(id)),
                    _ => {}
                }
            }
            (hidden, to.into_iter().collect::<Vec<_>>())
        };
        s.set_game(Some("Quake".into()));
        assert_eq!(sent(), (vec![], vec![2, 3]));
        s.set_hide(true);
        assert_eq!((sent().0, s.hiding()), (vec![true], Hiding { wanted: true, now: true, can: true }));
        s.set_game(Some("Doom".into()));
        assert_eq!(sent(), (vec![], vec![2]), "the older app hears nothing of us");
        // About to watch: shown at once, and the older app is told what it missed.
        s.state.lock().unwrap().starting.insert(3);
        s.sync_hidden(false);
        assert_eq!((sent(), s.hiding().now), ((vec![false], vec![3]), false));
        s.tend_hidden();
        s.state.lock().unwrap().starting.clear();
        s.tend_hidden();
        assert_eq!(sent().0, [] as [bool; 0], "not at once after it");
        s.state.lock().unwrap().quiet_since = Instant::now().checked_sub(HIDE_AFTER);
        s.tend_hidden();
        assert_eq!((sent().0, s.hiding().now), (vec![true], true));
        // Something short, begun and over between two looks: a while is counted from its end.
        s.state.lock().unwrap().starting.insert(3);
        s.sync_hidden(false);
        s.state.lock().unwrap().starting.clear();
        s.tend_hidden();
        assert_eq!(sent().0, [false]);
        s.set_hide(true);
        // A word of the older app that was on its way.
        for (from, kind) in [(3, "c/hi"), (2, "c/hi")] {
            server.send(ServerMsg::Signal { from, kind: kind.into(), payload: String::new() }).unwrap();
        }
        let wait = Instant::now();
        while s.voice_members().is_empty() {
            assert!(wait.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(s.voice_members(), [2]);
        sent();
        s.set_hide(false);
        assert_eq!(sent(), (vec![false], vec![3]));
    }

    /// The delay is said over the pair's link; through the server only to who may not know that.
    #[test]
    fn the_voices_delay_leaves_the_server() {
        gst::init().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let l = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("ws://{}/ws", l.local_addr().unwrap());
        rt.spawn(server::serve(l, server::Server::new(server::Config::default())));
        // What comes to each through the server is counted.
        let (said, heard) = mpsc::channel();
        let [ann, bob] = ["Ann", "Bob"].map(|name| {
            let (client, from) = ServerClient::join(&url, "room", name).unwrap();
            let ((to, rx), said, me) = (mpsc::channel(), said.clone(), client.id);
            std::thread::spawn(move || {
                for m in from {
                    if let ServerMsg::Signal { kind, payload, .. } = &m {
                        if kind == "c/lat" {
                            let _ = said.send((me, payload.clone()));
                        }
                    }
                    let _ = to.send(m);
                }
            });
            let s = Session::run(client, rx, "room", name, false).unwrap().0;
            s.start_chat(crate::config::IceConfig { stun: None, ..Default::default() }).unwrap();
            s
        });
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let wait = Instant::now();
            while !f() {
                assert!(wait.elapsed() < Duration::from_secs(30), "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let open = |s: &Session, id| s.chat().unwrap().states().contains(&(id, crate::chat::LinkState::Open));
        until("no link", &|| open(&ann, bob.id) && open(&bob, ann.id));
        let tell = |s: &Session, id, ms| s.voice_link(id).send(crate::voice::DELAY, ms);
        tell(&ann, bob.id, "21");
        assert_eq!(heard.recv_timeout(Duration::from_secs(5)), Ok((bob.id, "21".into())), "Bob may be of an older version");
        until("not over the link", &|| bob.state.lock().unwrap().delay_by_link.contains(&ann.id));
        tell(&bob, ann.id, "22");
        until("not over the link", &|| ann.state.lock().unwrap().delay_by_link.contains(&bob.id));
        tell(&ann, bob.id, "23");
        ann.voice_link(bob.id).send("state", "0 0");
        until("the rest goes as before", &|| bob.voice_states().contains_key(&ann.id));
        assert_eq!(heard.try_recv(), Err(mpsc::TryRecvError::Empty));
        // A browser has no use for it.
        let as_one_who = |can| {
            ann.state.lock().unwrap().delay_by_link.remove(&bob.id);
            ann.chat().unwrap().note_back(bob.id, "x-can", can);
            tell(&ann, bob.id, "24");
        };
        as_one_who("punch");
        assert_eq!(heard.recv_timeout(Duration::from_secs(5)), Ok((bob.id, "24".into())));
        as_one_who("1");
        assert_eq!(heard.recv_timeout(Duration::from_millis(300)), Err(mpsc::RecvTimeoutError::Timeout));
        ann.leave();
        bob.leave();
    }

    /// The server went down; we are the first one back. Ann talked with us and streamed, Bob only
    /// sat there, Eve left while there was no server.
    #[test]
    fn who_is_not_back_yet_is_still_here() {
        let peer = |id, streaming| PeerInfo { id, name: format!("P{id}"), streaming, hidden: false, meets_hidden: true, about: None };
        let all = vec![peer(2, true), peer(3, false), peer(4, false)];
        let (client, out) = ServerClient::local(1, all.clone());
        let (server, rx) = mpsc::channel();
        let (s, _events) = Session::run(client, rx, "room", "Me", false).unwrap();
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let wait = Instant::now();
            while !f() {
                assert!(wait.elapsed() < Duration::from_secs(5), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let here = || {
            let mut ids: Vec<_> = s.peers().iter().map(|p| p.id).collect();
            ids.sort();
            ids
        };
        let reached = || {
            let mut ids = s.others();
            ids.sort();
            ids
        };
        let told = || {
            let ids: std::collections::BTreeSet<_> = out.try_iter().filter_map(|m| if let ClientMsg::Signal { to, .. } = m { Some(to) } else { None }).collect();
            ids.into_iter().collect::<Vec<_>>()
        };
        for from in [2, 4] {
            server.send(ServerMsg::Signal { from, kind: "c/hi".into(), payload: String::new() }).unwrap();
        }
        // Each is told that we are in none.
        let byes = std::cell::Cell::new(0);
        until("no voice", &|| {
            byes.set(byes.get() + out.try_iter().filter(|m| matches!(m, ClientMsg::Signal { kind, .. } if kind == "c/bye")).count());
            byes.get() == 2 && s.voice_members() == [2, 4]
        });
        let welcome = |peers, restored| ServerMsg::Welcome { id: 1, room: String::new(), peers, title: None, token: None, relay: None, can_hide: true, can_create: None, restored, others: vec![], sfu: None };
        server.send(welcome(vec![], true)).unwrap();
        // Once more, before all are back: a server that keeps places knows no more than this.
        server.send(welcome(vec![peer(3, false)], false)).unwrap();
        until("Bob is not back", &|| reached() == [3]);
        assert_eq!((here(), s.voice_members()), (vec![1, 2, 3, 4], vec![2, 4]));
        assert!(s.peers().contains(&peer(2, true)), "her stream goes on");
        s.set_game(Some("Quake".into()));
        assert_eq!(told(), [3], "nothing to who is not there to hear it");
        server.send(ServerMsg::PeerJoined { peer: peer(2, true) }).unwrap();
        until("Ann is not back", &|| reached() == [2, 3]);
        until("Ann was not told what she missed", &|| told().contains(&2));
        // Time is up for Eve, but not while there is no server again.
        let time_is_up = |away| {
            s.client.reconnecting.store(away, Ordering::SeqCst);
            s.state.lock().unwrap().awaited_until = Some(Instant::now());
            server.send(ServerMsg::PeerUpdated { peer: peer(3, false) }).unwrap();
        };
        time_is_up(true);
        until("not put off", &|| s.state.lock().unwrap().awaited_until.is_some_and(|t| t > Instant::now() + GATHER / 2));
        assert_eq!(here(), [1, 2, 3, 4]);
        time_is_up(false);
        until("Eve is still there", &|| here() == [1, 2, 3]);
        until("Eve is still in voice", &|| s.voice_members() == [2]);
        // A server that kept our place knows who left. (We left voice while it was away.)
        s.state.lock().unwrap().left_voice = true;
        out.try_iter().count();
        server.send(welcome(vec![peer(3, false)], false)).unwrap();
        until("Ann is still there", &|| here() == [1, 3]);
        until("Ann is still in voice", &|| s.voice_members().is_empty());
        until("Bob was not told", &|| out.try_iter().any(|m| matches!(m, ClientMsg::Signal { to: 3, kind, .. } if kind == "c/bye")));
    }
}
