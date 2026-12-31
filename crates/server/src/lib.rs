//! Signaling server: rooms, presence, subscriptions and SDP/ICE relay over WebSocket.
//! It never carries media; it only forwards small JSON messages between peers in a room.

use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{ConnectInfo, RawQuery, State};
use axum::routing::get;
use axum::Router;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use protocol::{service, Back, ClientMsg, PeerId, PeerInfo, Resume, ServerMsg, MAX_NAME_LEN, MAX_PAYLOAD_LEN, MAX_ROOM_LEN, MAX_TITLE_LEN};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub mod sfu;
pub mod admin;
pub mod group;
mod handoff;
pub mod list;
mod locks;
mod many;
pub mod open;
mod push;
pub mod temp;
pub mod turn;
pub use temp::TempKey;

#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// How often the server pings each client.
    pub ping_interval: Duration,
    /// A client silent for this long is dropped from its room.
    pub idle_timeout: Duration,
    pub max_room_size: usize,
    /// Connections held at once; more are refused. One with many rooms (`many`) is one.
    pub max_connections: usize,
    /// Rooms on connections of `many`, all together; one more is closed as soon as it is opened,
    /// alone. Apart from `max_connections`: a line costs far less than a connection.
    pub max_lines: usize,
    /// A peer whose connection broke keeps its place this long, so it can come back with
    /// `Join::resume` while its direct streams go on; nobody is told it went.
    pub resume_grace: Duration,
    /// The same for a place that another server of the group gave.
    pub given_grace: Duration,
    /// For this long after the start, a place the server does not know is made anew from its signed
    /// token (`TempKey::place_token`): the server before went down without giving its places away.
    /// Later an unknown place is one that this server let go.
    pub restore_for: Duration,
    /// How long a handover's room (`protocol::service`) is open: its code's two minutes, and
    /// the profile's way.
    pub handover: Duration,
    /// How often at most the rooms' passwords are written to the store (`locks`).
    pub write_locks: Duration,
}

/// More than this in `Rooms::unwatched` is no room's doing.
const MAX_UNWATCHED: usize = 10_000;

/// For so long after a place was made anew its member hears that it was (`Welcome::restored`): the
/// first Welcome may be lost with its connection. The apps wait as long for who is not back.
const ANEW_FOR: Duration = Duration::from_secs(60);

impl Default for Config {
    fn default() -> Self {
        // Detects a vanished client in 4-6 s, inside the 10 s stage 2 target.
        Self { ping_interval: Duration::from_secs(2), idle_timeout: Duration::from_secs(4), max_room_size: 16, max_connections: MAX_CONNECTIONS, max_lines: MAX_LINES_IN_ALL, resume_grace: Duration::from_secs(20), given_grace: Duration::from_secs(60), restore_for: Duration::from_secs(600), handover: Duration::from_secs(600), write_locks: Duration::from_secs(120) }
    }
}

/// Bytes a connection may have queued and not yet written. A client that stops reading (or
/// one that is flooded through it) is cut off at this, instead of the server's memory
/// growing with the flood.
pub const MAX_QUEUED_BYTES: usize = 1024 * 1024;
/// `Config::max_connections` by default.
pub const MAX_CONNECTIONS: usize = 1000;
/// `Config::max_lines` by default.
pub const MAX_LINES_IN_ALL: usize = 4 * MAX_CONNECTIONS;
/// Messages a client may send in one second.
pub const MAX_MSGS_PER_SEC: u32 = 600;
/// A connection must join a room within this.
pub const JOIN_WITHIN: Duration = Duration::from_secs(10);

/// One that got a task (`protocol::make`), within this: a slow phone needs a while for it, and its
/// owner may be typing a name.
pub const MAKE_WITHIN: Duration = Duration::from_secs(60);

/// What the server writes to one connection: JSON text, counted in bytes while queued.
#[derive(Clone)]
struct Outbox {
    tx: mpsc::UnboundedSender<(String, bool)>,
    queued: Arc<AtomicUsize>,
    /// Woken when the queue overflows: the connection is cut off.
    overflow: Arc<tokio::sync::Notify>,
    /// Its app goes where the room goes (`ServerMsg::Moved`).
    follows: Arc<AtomicBool>,
}

impl Outbox {
    /// For a member who is not connected: what it is sent is lost, as on a broken connection.
    fn nowhere() -> Self {
        Self { tx: mpsc::unbounded_channel().0, queued: Arc::default(), overflow: Arc::default(), follows: Arc::new(AtomicBool::new(true)) }
    }

    fn send(&self, msg: ServerMsg) {
        // A temporary room ended (or was refused for it), or is elsewhere: nothing more comes after it.
        let last = match &msg {
            ServerMsg::Error { message } => message == protocol::temp::ENDED || message == protocol::LEAVING,
            m => matches!(m, ServerMsg::Moved { .. }),
        };
        let text = msg.to_json();
        if self.queued.load(Ordering::SeqCst) + text.len() > MAX_QUEUED_BYTES {
            self.overflow.notify_one();
            return;
        }
        self.queued.fetch_add(text.len(), Ordering::SeqCst);
        let _ = self.tx.send((text, last));
    }
}

struct Peer {
    info: PeerInfo,
    room: String,
    tx: Outbox,
    /// Streamers this peer watches.
    watching: HashSet<PeerId>,
    /// Secret for taking this place back (`Join::resume`).
    token: String,
    /// The connection that holds the place now; a broken older one must not remove it.
    conn: u64,
    /// The connection broke and the peer has not come back yet.
    away: bool,
    /// The relay login this member got (asked for again after each break); None: never asked.
    relay: Option<protocol::relay::Login>,
    /// In a handover's room: someone in it may use the relay in a room of theirs, so it is lent to
    /// this one (`Server::lends`).
    lent: bool,
    /// It asked for the relay: it is told when the rules change, also back from `Off`.
    relay_told: bool,
    /// A login is being made for it.
    relay_asked: bool,
    /// By which server this place was given (`handoff`), until its member comes.
    given: Option<String>,
    /// When this place was made anew (`Config::restore_for`).
    anew: Option<std::time::Instant>,
}

/// A secret nobody else can guess: two hashes keyed from the OS's randomness.
/// What a member says of its stream, if it has one and says no more than it may.
fn about_of(streaming: bool, about: Option<String>) -> Option<String> {
    about.filter(|a| streaming && !a.is_empty() && a.chars().count() <= protocol::MAX_ABOUT_LEN)
}

fn new_token(id: PeerId) -> String {
    use std::hash::BuildHasher;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let a = std::collections::hash_map::RandomState::new().hash_one((id, t));
    let b = std::collections::hash_map::RandomState::new().hash_one((t, id, a));
    format!("{a:016x}{b:016x}")
}

/// Ids go up from the time of the start in milliseconds: for a while two servers run side by side
/// (`handoff`), and theirs must not meet. Below 2^53, for JavaScript.
fn first_id() -> PeerId {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_millis() as u64)
}

#[derive(Default)]
struct Rooms {
    peers: HashMap<PeerId, Peer>,
    /// Display names of rooms that have members; dropped with the last one.
    titles: HashMap<String, String>,
    /// Temporary rooms whose end is scheduled.
    temp_ends: HashSet<String>,
    /// While places are made anew (`Config::restore_for`): streamers who are not back yet, each with
    /// one who stopped watching them meanwhile. They hear it once they are back.
    unwatched: HashSet<(PeerId, PeerId)>,
    /// Places that this server let go meanwhile: not made anew.
    let_go: HashMap<PeerId, Instant>,
}

impl Rooms {
    fn room_of(&self, id: PeerId) -> Option<&str> {
        self.peers.get(&id).map(|p| p.room.as_str())
    }

    fn send(&self, id: PeerId, msg: ServerMsg) {
        if let Some(p) = self.peers.get(&id) {
            p.tx.send(msg);
        }
    }

    /// Tells everyone else in `room` about `who`, except those who may not know of them.
    fn tell_of(&self, room: &str, who: &PeerInfo, msg: &ServerMsg) {
        for (id, p) in &self.peers {
            if *id != who.id && p.room == room && p.info.sees(who) {
                p.tx.send(msg.clone());
            }
        }
    }

    fn same_room(&self, a: PeerId, b: PeerId) -> bool {
        matches!((self.room_of(a), self.room_of(b)), (Some(x), Some(y)) if x == y)
    }

    /// In one room, and knowing of each other.
    fn meet(&self, a: PeerId, b: PeerId) -> bool {
        self.same_room(a, b) && self.peers[&a].info.meets(&self.peers[&b].info)
    }

    /// The others in `room` as `who` may know of them.
    fn others(&self, room: &str, who: &PeerInfo) -> Vec<PeerInfo> {
        self.peers.iter().filter(|(id, p)| **id != who.id && p.room == room && who.sees(&p.info)).map(|(_, p)| p.info.clone()).collect()
    }

    /// `id` hides or shows itself. To an app that knows of no hidden members it leaves the room
    /// or comes into it, and what they watched of each other ends.
    fn set_hidden(&mut self, id: PeerId, hidden: bool) {
        let Some(p) = self.peers.get_mut(&id).filter(|p| p.info.hidden != hidden) else { return };
        p.info.hidden = hidden;
        let (room, info) = (p.room.clone(), p.info.clone());
        let others: Vec<(PeerId, bool)> = self.peers.iter().filter(|(k, q)| **k != id && q.room == room).map(|(k, q)| (*k, q.info.meets_hidden)).collect();
        for (o, knows) in others {
            if knows {
                self.send(o, ServerMsg::PeerUpdated { peer: info.clone() });
                continue;
            }
            if !hidden {
                self.send(o, ServerMsg::PeerJoined { peer: info.clone() });
                continue;
            }
            for (viewer, streamer) in [(o, id), (id, o)] {
                if self.peers.get_mut(&viewer).is_some_and(|v| v.watching.remove(&streamer)) {
                    self.send(streamer, ServerMsg::UnsubscribeRequest { viewer });
                }
            }
            self.send(o, ServerMsg::PeerLeft { id });
        }
    }

    /// `streamer` is back: who stopped watching meanwhile.
    fn tell_unwatched(&mut self, streamer: PeerId) {
        let viewers: Vec<PeerId> = self.unwatched.iter().filter(|(s, _)| *s == streamer).map(|(_, v)| *v).collect();
        for viewer in viewers {
            self.unwatched.remove(&(streamer, viewer));
            self.send(streamer, ServerMsg::UnsubscribeRequest { viewer });
        }
    }

    fn remove(&mut self, id: PeerId) {
        let Some(peer) = self.peers.remove(&id) else { return };
        // (Who never came here may still: they are told where the room is when they ask for it.)
        if peer.given.is_none() {
            self.let_go.insert(id, Instant::now());
        }
        self.unwatched.retain(|(_, viewer)| *viewer != id);
        // Streamers this peer watched stop sending to it.
        for streamer in &peer.watching {
            self.send(*streamer, ServerMsg::UnsubscribeRequest { viewer: id });
        }
        for p in self.peers.values_mut() {
            p.watching.remove(&id);
        }
        self.tell_of(&peer.room, &peer.info, &ServerMsg::PeerLeft { id });
        if !self.peers.values().any(|p| p.room == peer.room) {
            self.titles.remove(&peer.room);
        }
    }
}

pub struct Server {
    cfg: Config,
    /// Signs and checks temporary rooms' codes; None: such rooms are refused.
    temp: Option<TempKey>,
    /// Owner-only rooms (STREAMER_OWNER_ROOMS, for a public server): only signed codes and
    /// these rooms open; None: any room opens (the default, for one's own server).
    owner_only: Option<std::collections::HashSet<String>>,
    /// Anyone may make a room here; None: only the owner, where `owner_only` is on.
    open: std::sync::OnceLock<Arc<open::Open>>,
    /// The owner's page; None: there is none.
    admin: std::sync::OnceLock<admin::Admin>,
    /// What the owner made, named and deleted there.
    list: list::List,
    /// Passwords of rooms anyone made.
    locks: locks::Locks,
    rooms: Mutex<Rooms>,
    started: std::time::Instant,
    next_id: AtomicU64,
    next_conn: AtomicU64,
    me: handoff::Me,
    /// The servers this one works with; None: it is alone.
    group: std::sync::OnceLock<Arc<group::Group>>,
    /// What gives one stream to many; None: there is none.
    sfu: std::sync::OnceLock<Arc<dyn sfu::Sfu>>,
    /// The relay (TURN) for pairs with no direct path; None: there is none.
    relay: Option<Arc<turn::Relay>>,
    /// Where the source code of this server is, when not at SOURCE.
    source: std::sync::OnceLock<String>,
    /// Connections open now.
    connections: AtomicUsize,
    /// Lines open now on those of `many`.
    lines: AtomicUsize,
    /// Bytes received from all clients, for checking that no media passes through.
    pub bytes_in: AtomicU64,
}

impl Server {
    pub fn new(cfg: Config) -> Arc<Self> {
        Self::with_temp(cfg, None)
    }

    /// Like `new`, also taking temporary rooms signed with `temp`.
    pub fn with_temp(cfg: Config, temp: Option<TempKey>) -> Arc<Self> {
        Self::with_rooms(cfg, temp, None)
    }

    /// Like `with_temp`; `owner_only`: only signed codes and the rooms listed open.
    pub fn with_rooms(cfg: Config, temp: Option<TempKey>, owner_only: Option<std::collections::HashSet<String>>) -> Arc<Self> {
        Self::with_relay(cfg, temp, owner_only, None)
    }

    /// The source code of a changed server, for the link on its pages: the AGPL asks whoever runs
    /// one for others to offer them its code. Only the first call counts.
    pub fn set_source(&self, url: &str) -> Result<(), &'static str> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err("the source code's address does not begin with https:// or http://");
        }
        self.source.set(url.into()).map_err(|_| "the source code's address is set already")
    }

    /// Like `with_rooms`; `relay`: the TURN server pairs with no direct path may use. Its
    /// traffic is watched only inside a tokio runtime (`watch_relay`, started by `serve`).
    pub fn with_relay(cfg: Config, temp: Option<TempKey>, owner_only: Option<std::collections::HashSet<String>>, relay: Option<turn::Config>) -> Arc<Self> {
        let relay = relay.map(|c| Arc::new(turn::Relay::new(c)));
        Arc::new(Self { cfg, temp, owner_only, relay, open: Default::default(), admin: Default::default(), list: Default::default(), locks: Default::default(), rooms: Mutex::default(), started: std::time::Instant::now(), next_id: AtomicU64::new(first_id()), next_conn: AtomicU64::new(1), me: Default::default(), group: Default::default(), sfu: Default::default(), source: Default::default(), connections: AtomicUsize::new(0), lines: AtomicUsize::new(0), bytes_in: AtomicU64::new(0) })
    }

    /// Lets anyone make a room, by codes signed with the owner's secret: it takes `temp`, and means
    /// something only with `owner_only`. Only the first call counts.
    pub fn set_open(&self, open: open::Open) {
        let _ = self.open.set(Arc::new(open));
    }

    pub fn router(self: &Arc<Self>) -> Router {
        let admin = self.admin.get().map_or_else(Router::new, |_| admin::routes());
        let group = self.group.get().map_or_else(Router::new, |_| group::routes(self));
        Router::new()
            .merge(admin)
            .merge(group)
            .route("/ws", get(upgrade))
            // Health check for the host, and the target of the keep-alive request.
            .route("/live", get(|| async { "ok" }))
            // A notification from a member's web page to a phone's push service.
            .route("/push", push::route())
            // The members' places, from the server this one replaces.
            .route("/handoff", handoff::route())
            // Invite links: a page that opens the app on that room, or shows the code.
            .route("/j/{code}", get(invite_page))
            // A temporary room's invite: the same page, with its end time.
            .route("/t/{code}", get(temp_invite_page))
            .with_state(self.clone())
    }

    pub fn peer_count(&self) -> usize {
        self.rooms.lock().unwrap().peers.len()
    }

    /// The relay, if `room` may use it. Of the rooms the apps make for themselves only a
    /// handover's may, and only when `lent`.
    fn relay_for(&self, room: &str, lent: bool) -> Option<&Arc<turn::Relay>> {
        self.relay.as_ref().filter(|r| match service::kind(room) {
            None => r.room_may(room, self.made_by(room)),
            Some(kind) => kind == service::Kind::Handover && lent,
        })
    }

    /// Whether who joins the handover's `room` with `pass` (codes of their rooms) brings the relay
    /// to it: one of those rooms may use it. So nobody gets a login here who could not have one there.
    fn lends(&self, room: &str, pass: &[String]) -> bool {
        service::kind(room) == Some(service::Kind::Handover)
            && self.relay.as_ref().is_some_and(|r| pass.iter().take(service::MAX_PASS).any(|p| service::kind(p).is_none() && self.temp_ends(p).is_ok() && r.room_may(p, self.made_by(p))))
    }

    /// Made with the owner's secret.
    fn signed(&self, room: &str) -> bool {
        self.temp.as_ref().is_some_and(|k| k.check(room).is_some())
    }

    /// Made here for someone who asked (`create`), while anyone may.
    fn made_by_anyone(&self, room: &str) -> bool {
        self.open.get().is_some() && self.temp.as_ref().is_some_and(|k| k.check_open(room))
    }

    /// `made_by_anyone`, also where any room opens (`create` in a group).
    fn lasts_for_anyone(&self, room: &str) -> bool {
        self.made_by_anyone(room) || self.owner_only.is_none() && self.temp.as_ref().is_some_and(|k| k.check_open(room))
    }

    fn made_by(&self, room: &str) -> turn::By {
        if self.signed(room) {
            turn::By::Owner
        } else if self.made_by_anyone(room) {
            turn::By::Anyone
        } else {
            turn::By::Unknown
        }
    }

    /// Whether a room made by anyone has a password.
    fn locked(&self, room: &str) -> bool {
        protocol::temp::decode_open(room).is_some_and(|o| o.locked) && self.made_by_anyone(room)
    }

    fn can_create(&self) -> bool {
        self.open.get().is_some() || self.owner_only.is_none()
    }

    /// Answers `ClientMsg::Create`. Nothing is kept: the room is there once someone joins it.
    /// `task`: the one given on this connection, taken with whatever answer comes to it.
    fn create(&self, place: &Place, task: &mut Option<(String, u32)>, answer: Option<u64>, locked: bool) -> Result<ServerMsg, String> {
        let Some(open) = self.open.get() else {
            if self.owner_only.is_some() {
                return Err(protocol::temp::OWNER_ONLY.into());
            }
            if locked {
                return Err(protocol::temp::OFF.into());
            }
            if let (Some(_), Some(key)) = (self.group.get(), &self.temp) {
                return Ok(ServerMsg::Created { room: key.make_open(false, self.home_for_new()), key: None });
            }
            // Any code opens here; one as the apps make them themselves.
            let mut b = [0u8; 12];
            getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
            return Ok(ServerMsg::Created { room: b.iter().map(|x| protocol::temp::ABC[(x & 31) as usize] as char).collect(), key: None });
        };
        let key = self.temp.as_ref().ok_or(protocol::temp::OFF)?;
        if !place.ours {
            return Err(protocol::temp::NOT_FROM_HERE.into());
        }
        let solved = task.take().is_some_and(|(t, bits)| answer.is_some_and(|a| protocol::make::solves(&t, bits, a)));
        if !solved {
            let bits = open.task(place.who, Instant::now()).ok_or(protocol::temp::WAIT)?;
            let mut b = [0u8; 16];
            getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
            let t: String = b.iter().map(|x| format!("{x:02x}")).collect();
            *task = Some((t.clone(), bits));
            return Ok(ServerMsg::Task { task: t, bits });
        }
        if !open.make(place.who, Instant::now()) {
            return Err(protocol::temp::WAIT.into());
        }
        let room = key.make_open(locked, if self.group.get().is_some() { self.home_for_new() } else { open.home });
        Ok(ServerMsg::Created { key: Some(key.maker_key(&room)), room })
    }

    /// Answers `ClientMsg::Lock`. Who is in the room stays; the next to come needs the new one.
    fn lock(&self, who: Option<IpAddr>, room: String, maker: &str, lock: Option<String>) -> Result<ServerMsg, String> {
        use protocol::temp::{INVALID, NOT_YOURS, WAIT};
        let (Some(open), Some(key)) = (self.open.get(), self.temp.as_ref()) else { return Err(NOT_YOURS.into()) };
        if !open.may_try(who, Instant::now()) {
            return Err(WAIT.into());
        }
        if !self.locked(&room) || !key.is_maker(&room, maker) {
            open.wrong(who, Instant::now(), open::WRONG_PASSWORD);
            return Err(NOT_YOURS.into());
        }
        if lock.as_ref().is_some_and(|l| !protocol::make::is_lock(l)) {
            return Err(INVALID.into());
        }
        let locked = lock.is_some();
        if !self.locks.set(&room, lock.map(|l| key.seal(&room, &l))) {
            return Err(WAIT.into());
        }
        self.tell_group();
        Ok(ServerMsg::Locked { room, locked })
    }

    /// Where servers copy the passwords to each other: whether some of them have yet to come. Until
    /// they all did, a room with none here says that the server is starting.
    pub fn await_passwords(&self, on: bool) {
        self.locks.awaited(on);
    }

    /// Whether `resume` is a place in `room` that this server has or may make anew (`join_checked`);
    /// when it was given in the latter case (unix seconds).
    fn place_of(&self, room: &str, resume: Option<&Resume>, back: bool) -> (bool, Option<u64>) {
        let Some(r) = resume else { return (false, None) };
        let rooms = self.rooms.lock().unwrap();
        match rooms.peers.get(&r.id) {
            Some(p) => (p.token == r.token && p.room == room, None),
            None if back && self.restoring(room) && !self.let_go(&rooms, room, r.id) => (false, self.temp.as_ref().and_then(|k| k.placed(room, r.id, &r.token))),
            None => (false, None),
        }
    }

    /// Why `lock` does not open `room`, if it does not; else whether only the place in `resume` does.
    /// Who takes one back needs no password: a changed one throws nobody out, also when their
    /// connection breaks. One from before the server went down does as long as it is the same password.
    fn shut(&self, room: &str, lock: Option<&str>, resume: Option<&Resume>, back: bool) -> Result<bool, &'static str> {
        use locks::Has;
        use protocol::temp::{LOCKED, NO_PASSWORD, STARTING, WRONG_PASSWORD};
        if !self.locked(room) {
            return Ok(false);
        }
        let (here, given) = self.place_of(room, resume, back);
        if here {
            return Ok(true);
        }
        match self.locks.of(room, self.list.store().is_some()) {
            Has::Off => Ok(false),
            Has::Starting => Err(STARTING),
            Has::Nothing => Err(NO_PASSWORD),
            Has::Password { is, at } => match lock {
                Some(l) if self.temp.as_ref().is_some_and(|k| k.sealed(room, l, &is)) => Ok(false),
                // (`at` is in milliseconds: within the same second, who was first is not known.)
                _ if given.is_some_and(|g| g.saturating_mul(1000) > at) => Ok(true),
                Some(_) => Err(WRONG_PASSWORD),
                None => Err(LOCKED),
            },
        }
    }

    /// `join_from`, for a room that is on this server; else where it is (`group`).
    #[allow(clippy::too_many_arguments)]
    fn enter(self: &Arc<Self>, tried: Option<&[String]>, who: Option<IpAddr>, room: String, name: String, title: Option<String>, resume: Option<Resume>, pass: &[String], hidden: Option<bool>, lock: Option<&str>, back: Option<Back>, tx: Outbox) -> Result<(PeerId, u64), ServerMsg> {
        if let Some(there) = self.elsewhere(&room, tried) {
            return Err(there);
        }
        tx.follows.store(tried.is_some(), Ordering::Relaxed);
        self.join_from(who, room, name, title, resume, pass, hidden, lock, back, tx).map_err(|message| ServerMsg::Error { message })
    }

    /// `join` for someone at `who`: after too many wrong codes none is looked at for a while.
    #[allow(clippy::too_many_arguments)]
    fn join_from(self: &Arc<Self>, who: Option<IpAddr>, room: String, name: String, title: Option<String>, resume: Option<Resume>, pass: &[String], hidden: Option<bool>, lock: Option<&str>, back: Option<Back>, tx: Outbox) -> Result<(PeerId, u64), String> {
        use protocol::temp::{INVALID, OWNER_ONLY, WAIT, WRONG_PASSWORD};
        let Some(open) = self.open.get() else { return self.join(room, name, title, resume, pass, hidden, back, tx) };
        if !open.may_try(who, Instant::now()) {
            return Err(WAIT.into());
        }
        // (A deleted one says so below.)
        let by_place = match self.shut(&room, lock, resume.as_ref(), back.is_some()) {
            Err(why) if !self.deleted(&room) => {
                if why == WRONG_PASSWORD {
                    open.wrong(who, Instant::now(), open::WRONG_PASSWORD);
                }
                return Err(why.into());
            }
            opens => opens == Ok(true),
        };
        let only = back.as_ref().is_some_and(|b| b.only);
        // No other place without the password, should this one go just now.
        let mine = if by_place { Some(Back { only: true, ..back.clone().unwrap_or_default() }) } else { back.clone() };
        let joined = self.join(room.clone(), name.clone(), title.clone(), resume, pass, hidden, mine, tx.clone());
        if by_place && !only && joined.as_ref().is_err_and(|e| e == protocol::PLACE_GONE) {
            return self.join_from(who, room, name, title, None, pass, hidden, lock, back, tx);
        }
        match &joined {
            Ok(_) => self.locks.used(&room),
            Err(e) if e == INVALID || e == OWNER_ONLY => open.wrong(who, Instant::now(), 1),
            Err(_) => {}
        }
        joined
    }

    /// `rules` of the relay as they are in `room`.
    fn relay_rules(&self, relay: &turn::Relay, rules: &protocol::relay::Rules, room: &str) -> protocol::relay::Rules {
        match service::kind(room) {
            None => relay.rules_in(rules, room, self.made_by(room)),
            Some(_) => turn::Relay::rules_for_handover(rules),
        }
    }

    /// How long a login given in `room` lasts: a handover's no longer than its room.
    fn login_ttl(&self, relay: &turn::Relay, room: &str) -> Duration {
        if service::kind(room).is_some() { self.cfg.handover.min(relay.cfg.ttl) } else { relay.cfg.ttl }
    }

    /// Answers `ClientMsg::Relay`: the rules and a login. The login is made out of the locks (a
    /// request to the provider), one at a time per member, and handed out again while fresh.
    fn give_login(self: &Arc<Self>, id: PeerId) -> Option<String> {
        use protocol::relay::{NOT_HERE, UNAVAILABLE};
        let mut rooms = self.rooms.lock().unwrap();
        let p = rooms.peers.get_mut(&id)?;
        let Some(relay) = self.relay_for(&p.room, p.lent).cloned() else { return Some(NOT_HERE.into()) };
        p.relay_told = true;
        let rules = self.relay_rules(&relay, &relay.rules(), &p.room);
        let ttl = self.login_ttl(&relay, &p.room);
        if rules.allow.nothing() {
            p.tx.send(ServerMsg::Relay { rules, login: None });
            return None;
        }
        if let Some(login) = p.relay.clone().filter(|l| relay.fresh(l, ttl)) {
            p.tx.send(ServerMsg::Relay { rules, login: Some(login) });
            return None;
        }
        if std::mem::replace(&mut p.relay_asked, true) {
            return None;
        }
        drop(rooms);
        let me = self.clone();
        tokio::spawn(async move {
            let r = relay.clone();
            let made = tokio::task::spawn_blocking(move || r.login(ttl)).await.unwrap_or_else(|_| Err("the request broke".into()));
            let mut rooms = me.rooms.lock().unwrap();
            // The traffic may have run out meanwhile: the login is then not given (and
            // `take_back` has it).
            let Some(p) = rooms.peers.get_mut(&id) else { return };
            let rules = me.relay_rules(&relay, &relay.rules(), &p.room);
            p.relay_asked = false;
            match made {
                Ok(login) => {
                    let login = (!rules.allow.nothing()).then_some(login);
                    p.relay = login.clone();
                    p.tx.send(ServerMsg::Relay { rules, login });
                }
                Err(e) => {
                    eprintln!("server: relay: no login: {e}");
                    p.tx.send(ServerMsg::Error { message: UNAVAILABLE.into() });
                }
            }
        });
        None
    }

    /// Reads the relay's traffic every few minutes, and tells everyone who asked for the relay when
    /// the rules change; at the limit's end the logins are taken back.
    async fn watch_relay(server: std::sync::Weak<Self>, relay: Arc<turn::Relay>) {
        let r = relay.clone();
        match tokio::task::spawn_blocking(move || r.check_key()).await {
            Ok(Ok(true)) => println!("server: relay: the TURN key works"),
            Ok(Ok(false)) => println!("server: relay: on, with one fixed login (not checked)"),
            Ok(Err(e)) => eprintln!("server: relay: {e}"),
            Err(_) => eprintln!("server: relay: checking the TURN key broke"),
        }
        let Some(every) = relay.cfg.meter.as_ref().map(|m| m.every) else { return };
        let mut told = relay.rules();
        let mut counted = false;
        loop {
            let r = relay.clone();
            match tokio::task::spawn_blocking(move || r.measure()).await {
                Ok(Ok(())) => {
                    if !std::mem::replace(&mut counted, true) {
                        println!("server: relay: the traffic count works: {}% of the month used", relay.rules().used_pct.unwrap_or(0));
                    }
                }
                Ok(Err(e)) => eprintln!("server: relay: {e}"),
                Err(_) => eprintln!("server: relay: reading the traffic broke"),
            }
            let rules = relay.rules();
            let Some(me) = server.upgrade() else { return };
            let changed = (rules.level, rules.allow) != (told.level, told.allow);
            if changed {
                println!("server: relay: {:?}, {}% of the month used", rules.level, rules.used_pct.map_or("?".into(), |p| p.to_string()));
            }
            // Who watches over the relay sees how much is used.
            if changed || (rules.allow.phone_kbit > 0 && rules.used_pct != told.used_pct) {
                let mut rooms = me.rooms.lock().unwrap();
                for p in rooms.peers.values_mut().filter(|p| p.relay_told) {
                    p.tx.send(ServerMsg::Relay { rules: me.relay_rules(&relay, &rules, &p.room), login: None });
                    if rules.allow.nothing() {
                        p.relay = None;
                    }
                }
            }
            told = rules;
            drop(me);
            // Each round while it is off: one that could not be taken back is tried again.
            if told.level == protocol::relay::Level::Off {
                let r = relay.clone();
                let _ = tokio::task::spawn_blocking(move || r.take_back()).await;
            }
            tokio::time::sleep(every).await;
        }
    }

    /// Applies one message from `id`. Returns an error to send back, if any.
    fn handle(self: &Arc<Self>, id: PeerId, msg: ClientMsg) -> Option<String> {
        if msg == ClientMsg::Relay {
            return self.give_login(id);
        }
        let mut rooms = self.rooms.lock().unwrap();
        let service = rooms.room_of(id).and_then(service::kind).is_some();
        if service && matches!(msg, ClientMsg::SetStreaming { .. } | ClientMsg::Subscribe { .. }) {
            return Some("no streams in this room".into());
        }
        match msg {
            ClientMsg::Join { .. } | ClientMsg::Create { .. } | ClientMsg::Lock { .. } => Some("already joined".into()),
            ClientMsg::Alive | ClientMsg::Leave | ClientMsg::Relay => None,
            ClientMsg::SetStreaming { streaming, about } => {
                let p = rooms.peers.get_mut(&id)?;
                p.info.streaming = streaming;
                p.info.about = about_of(streaming, about);
                let (room, info) = (p.room.clone(), p.info.clone());
                let watchers: Vec<PeerId> = if streaming {
                    vec![]
                } else {
                    rooms.peers.iter().filter(|(_, q)| q.watching.contains(&id)).map(|(k, _)| *k).collect()
                };
                for w in watchers {
                    if let Some(q) = rooms.peers.get_mut(&w) {
                        q.watching.remove(&id);
                    }
                }
                rooms.tell_of(&room, &info, &ServerMsg::PeerUpdated { peer: info.clone() });
                None
            }
            ClientMsg::SetHidden { hidden } => {
                if !rooms.peers.get(&id)?.info.meets_hidden {
                    return Some("joined as an app that knows of no hidden members".into());
                }
                rooms.set_hidden(id, hidden);
                None
            }
            ClientMsg::Subscribe { streamer, quality } => {
                if streamer == id || !rooms.meet(id, streamer) {
                    return Some(protocol::no_peer(streamer));
                }
                if !rooms.peers[&streamer].info.streaming {
                    return Some(format!("peer {streamer} is not streaming"));
                }
                if rooms.peers.get_mut(&id)?.watching.insert(streamer) {
                    rooms.send(streamer, ServerMsg::SubscribeRequest { viewer: id, quality });
                }
                None
            }
            ClientMsg::Unsubscribe { streamer } => {
                let watched = rooms.peers.get_mut(&id)?.watching.remove(&streamer);
                // Watched before the server went down, maybe: the streamer still sends to them.
                let before = !watched && rooms.room_of(id).is_some_and(|r| self.restoring(r));
                if watched || before && rooms.same_room(id, streamer) {
                    rooms.send(streamer, ServerMsg::UnsubscribeRequest { viewer: id });
                } else if before && rooms.unwatched.len() < MAX_UNWATCHED && rooms.unwatched.iter().filter(|(_, v)| *v == id).count() < self.cfg.max_room_size {
                    rooms.unwatched.insert((streamer, id));
                }
                None
            }
            ClientMsg::Signal { to, kind, payload } => {
                if payload.len() > if service { service::MAX_PAYLOAD_LEN } else { MAX_PAYLOAD_LEN } {
                    return Some("payload too large".into());
                }
                if !rooms.meet(id, to) {
                    return Some(protocol::no_peer(to));
                }
                rooms.send(to, ServerMsg::Signal { from: id, kind, payload });
                None
            }
        }
    }

    /// Joins `room`, or takes back a kept place with `resume`. Returns the peer id and the
    /// connection number that now holds it.
    #[allow(clippy::too_many_arguments)]
    fn join(self: &Arc<Self>, room: String, name: String, title: Option<String>, resume: Option<Resume>, pass: &[String], hidden: Option<bool>, back: Option<Back>, tx: Outbox) -> Result<(PeerId, u64), String> {
        // Counted in characters, not bytes: a Cyrillic letter is two bytes, so a 17-letter
        // Ukrainian name was refused as too long.
        if room.is_empty() || room.chars().count() > MAX_ROOM_LEN || name.is_empty() || name.chars().count() > MAX_NAME_LEN {
            return Err("room or name is empty or too long".into());
        }
        let (ends, title) = match service::kind(&room) {
            Some(kind) => (self.service_ends(kind, &room, pass)?, None),
            None => (self.temp_ends(&room)?, title),
        };
        let lends = self.lends(&room, pass);
        let joined = self.join_checked(room.clone(), name, title, resume, lends, hidden, back, tx)?;
        if self.owner_only.is_some() && self.signed(&room) {
            self.list.see(&room);
        }
        self.note_guest(&room);
        // Deleted since it was looked at above.
        if self.deleted(&room) {
            self.end_room(&room);
        }
        if let Some(ends) = ends {
            self.schedule_end(room, ends);
        }
        Ok(joined)
    }

    /// For a temporary room's code: its end time, or why it cannot be joined. None for any
    /// other room, and for a lasting signed one. With owner-only rooms on, any other room
    /// must be on the list.
    fn temp_ends(&self, room: &str) -> Result<Option<u64>, String> {
        // The apps know this answer: they say so and take the room off their list.
        if self.deleted(room) {
            return Err(protocol::temp::ENDED.into());
        }
        if !protocol::temp::looks_temp(room) {
            if self.owner_only.as_ref().is_some_and(|allow| !allow.contains(room)) {
                return Err(protocol::temp::OWNER_ONLY.into());
            }
            return Ok(None);
        }
        let key = self.temp.as_ref().ok_or(protocol::temp::OFF)?;
        if self.lasts_for_anyone(room) {
            return Ok(None);
        }
        let ends = key.check(room).ok_or(protocol::temp::INVALID)?;
        if protocol::temp::is_forever(ends) {
            return Ok(None);
        }
        if protocol::temp::now() >= ends {
            return Err(protocol::temp::ENDED.into());
        }
        Ok(Some(ends))
    }

    /// For a room the apps make for themselves: its end, or why it cannot be joined. With
    /// owner-only rooms on, only who has the code of a room that opens here may make one, so
    /// it gives a stranger nothing; the phone that read a handover's code has none yet, and
    /// comes to the one who has.
    fn service_ends(&self, kind: service::Kind, room: &str, pass: &[String]) -> Result<Option<u64>, String> {
        let known = self.owner_only.is_none() || pass.iter().take(service::MAX_PASS).any(|r| self.temp_ends(r).is_ok());
        let awaited = || kind == service::Kind::Handover && self.rooms.lock().unwrap().peers.values().any(|p| p.room == room);
        if !known && !awaited() {
            return Err(protocol::temp::OWNER_ONLY.into());
        }
        Ok((kind == service::Kind::Handover).then(|| protocol::temp::now() + self.cfg.handover.as_secs()))
    }

    /// Once per temporary room while it has members: at its end everyone in it is told and dropped,
    /// with no place kept.
    fn schedule_end(self: &Arc<Self>, room: String, ends: u64) {
        if !self.rooms.lock().unwrap().temp_ends.insert(room.clone()) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            // Unix time, not the monotonic clock: the end is a moment on the wall clock.
            loop {
                let left = (ends * 1000).saturating_sub(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0));
                if left == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(left)).await;
            }
            me.end_room(&room);
        });
    }

    fn end_room(&self, room: &str) {
        let mut rooms = self.rooms.lock().unwrap();
        rooms.temp_ends.remove(room);
        let ids: Vec<PeerId> = rooms.peers.iter().filter(|(_, p)| p.room == room).map(|(k, _)| *k).collect();
        // Told first; the connection closes after this message (see `session`).
        for id in &ids {
            rooms.send(*id, ServerMsg::Error { message: protocol::temp::ENDED.into() });
        }
        for id in ids {
            rooms.remove(id);
        }
        println!("server: a room ended");
    }

    /// Whether a place in `room` this server does not know may be one of the server before it.
    fn restoring(&self, room: &str) -> bool {
        self.started.elapsed() < self.cfg.restore_for || self.took_over(room)
    }

    /// Whether the place `id` in `room` was let go here, and not taken anew on another server after that.
    fn let_go(&self, rooms: &Rooms, room: &str, id: PeerId) -> bool {
        rooms.let_go.get(&id).is_some_and(|t| self.was_away(room).is_none_or(|a| a < *t))
    }

    /// The other servers hear of a change at once.
    fn tell_group(&self) {
        if let Some(g) = self.group.get() {
            g.tell();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn join_checked(&self, room: String, name: String, title: Option<String>, resume: Option<Resume>, lends: bool, hidden: Option<bool>, back: Option<Back>, tx: Outbox) -> Result<(PeerId, u64), String> {
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
        let mut rooms = self.rooms.lock().unwrap();
        if self.started.elapsed() >= self.cfg.restore_for {
            // (In a group a room of another server may come at any time, `Server::took_over`.)
            if self.group.get().is_none() {
                (rooms.unwatched, rooms.let_go) = Default::default();
            } else if rooms.let_go.len() > 2 * self.cfg.max_connections {
                rooms.let_go.retain(|_, t| t.elapsed() < self.cfg.restore_for);
            }
        }
        // The phone names no room: the relay is here for it when the PC it comes to brought it.
        let lent = lends || rooms.peers.values().any(|p| p.room == room && p.lent);
        let relay = self.relay_for(&room, lent).map(|r| self.relay_rules(r, &r.rules(), &room));
        let mut anew = None;
        if let Some(r) = resume {
            let title = rooms.titles.get(&room).cloned();
            if let Some(p) = rooms.peers.get_mut(&r.id).filter(|p| p.token == r.token && p.room == room) {
                p.tx = tx.clone();
                p.conn = conn;
                p.away = false;
                p.given = None;
                p.lent |= lent;
                // The place may come from a server that did not know of this (`handoff`).
                let learned = hidden.is_some() && !std::mem::replace(&mut p.info.meets_hidden, hidden.is_some());
                let info = p.info.clone();
                let restored = p.anew.is_some_and(|t| t.elapsed() < ANEW_FOR);
                if learned {
                    rooms.tell_of(&room, &info, &ServerMsg::PeerUpdated { peer: info.clone() });
                }
                let peers = rooms.others(&room, &info);
                let others = self.others(&room);
                tx.send(ServerMsg::Welcome { id: r.id, room, peers, title, token: Some(r.token), relay, can_hide: true, can_create: Some(self.can_create()), restored, others, sfu: self.sfu_rules() });
                rooms.tell_unwatched(r.id);
                // Changed while the connection was broken.
                if info.meets_hidden {
                    rooms.set_hidden(r.id, hidden == Some(true));
                }
                return Ok((r.id, conn));
            }
            // Signed by the server before this one, or by us for another member: made anew below, under
            // the same id. An app that does not say how the place was gets a new one, as ever.
            if back.is_some() && self.restoring(&room) && !rooms.peers.contains_key(&r.id) && !self.let_go(&rooms, &room, r.id) && self.temp.as_ref().is_some_and(|k| k.placed(&room, r.id, &r.token).is_some()) {
                anew = Some(r);
            }
            // Too late or unknown: an ordinary join, with a new id.
        }
        let back = back.unwrap_or_default();
        if back.only && anew.is_none() {
            return Err(protocol::PLACE_GONE.into());
        }
        if rooms.peers.values().filter(|p| p.room == room).count() >= service::kind(&room).map_or(self.cfg.max_room_size, |k| k.max_members()) {
            return Err("room is full".into());
        }
        let restored = anew.is_some();
        let (id, token) = match anew {
            Some(r) => (r.id, r.token),
            None => {
                let id = self.next_id.fetch_add(if self.group.get().is_some() { group::IDS_APART } else { 1 }, Ordering::Relaxed);
                (id, self.temp.as_ref().map_or_else(|| new_token(id), |k| k.place_token(&room, id)))
            }
        };
        let streams = service::kind(&room).is_none();
        let streaming = restored && streams && back.streaming;
        let info = PeerInfo { id, name, streaming, hidden: hidden == Some(true), meets_hidden: hidden.is_some(), about: about_of(streaming, back.about) };
        if let Some(t) = title.map(|t| t.trim().chars().take(MAX_TITLE_LEN).collect::<String>()).filter(|t| !t.is_empty()) {
            rooms.titles.entry(room.clone()).or_insert(t);
        }
        let title = rooms.titles.get(&room).cloned();
        tx.send(ServerMsg::Welcome { id, room: room.clone(), peers: rooms.others(&room, &info), title, token: Some(token.clone()), relay, can_hide: true, can_create: Some(self.can_create()), restored, others: self.others(&room), sfu: self.sfu_rules() });
        rooms.tell_of(&room, &info, &ServerMsg::PeerJoined { peer: info.clone() });
        rooms.peers.insert(id, Peer { info, room, tx, watching: HashSet::new(), token, conn, away: false, relay: None, lent, relay_told: restored && back.relay, relay_asked: false, given: None, anew: restored.then(std::time::Instant::now) });
        rooms.tell_unwatched(id);
        Ok((id, conn))
    }

    fn leave(&self, id: PeerId) {
        self.rooms.lock().unwrap().remove(id);
    }

    /// Connection `conn` of `id` broke: keep the place for the grace period, then drop it
    /// unless a newer connection took it back.
    fn broke(self: &Arc<Self>, id: PeerId, conn: u64) {
        {
            let mut rooms = self.rooms.lock().unwrap();
            match rooms.peers.get_mut(&id) {
                Some(p) if p.conn == conn => p.away = true,
                _ => return,
            }
        }
        // Whoever is asked whether to go to another server (`media::group::Another`) needs longer.
        let given = self.group.get().is_some() && self.rooms.lock().unwrap().peers.get(&id).is_some_and(|p| p.given.is_some());
        let (me, grace) = (self.clone(), if given { self.cfg.resume_grace.max(self.cfg.given_grace) } else { self.cfg.resume_grace });
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let mut rooms = me.rooms.lock().unwrap();
            if rooms.peers.get(&id).is_some_and(|p| p.away && p.conn == conn) {
                rooms.remove(id);
            }
        });
    }
}

/// The page behind an invite link (`/j/K7Q2-9XMB-4TQ1`). Messengers make https links
/// clickable but not `backseat://` ones, so the link comes here and the page hands the
/// code to the app: on Windows by itself, on Android, a Mac and Linux to the web app by its
/// button. No link opens the installed web app on an iPhone: there the invite is copied. On a
/// computer a QR code of the same link is for the phone beside it. Self-contained: no scripts or styles from anywhere else.
/// A room's invite (`/j/CODE`, optionally `?title=...`: the room's name, carried on to the
/// app as a temporary room's is, for a room nobody is in yet to show its name).
async fn invite_page(
    headers: axum::http::HeaderMap,
    State(server): State<Arc<Server>>,
    axum::extract::Path(code): axum::extract::Path<String>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let clean = clean_code(&code);
    // A room's 12 characters, or a lasting room made by the owner (signed, no end) or by anyone.
    let lasting = server.temp.as_ref().and_then(|k| k.check(&clean)).is_some_and(protocol::temp::is_forever) || server.lasts_for_anyone(&clean);
    // With owner-only rooms on, a room not on the list is no invite either: the page would
    // otherwise show for any code and the app be refused only on joining.
    let listed = || server.owner_only.as_ref().is_none_or(|allow| allow.contains(&clean));
    if !lasting && (clean.len() != 12 || !listed()) {
        return (axum::http::StatusCode::NOT_FOUND, "no such invite").into_response();
    }
    let title = q.get("title").map(|t| t.trim().chars().take(MAX_TITLE_LEN).collect::<String>()).filter(|t| !t.is_empty());
    let href = match &title {
        Some(t) => format!("{clean}?title={}", percent_encode(t)),
        None => clean.clone(),
    };
    page(&server, &headers, 'j', &href, &clean, None, title.as_deref())
}

/// The web app, for a phone, a Mac or Linux. What follows the `#` stays in the browser: its
/// host does not see the invite.
const WEB_APP: &str = "https://artemna.github.io/backseat/#join=";

/// This server's address as the person who asks sees it: whether it is https, and the host. A
/// proxy in front says the outside scheme (X-Forwarded-Proto) and host.
fn own_address(headers: &axum::http::HeaderMap) -> Option<(bool, String)> {
    let get = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|v| v.split(',').next().unwrap_or(v).trim().to_string());
    let host = get("x-forwarded-host").or_else(|| get("host")).filter(|h| !h.is_empty() && !h.contains(['/', ' ', '"', '<', '>']))?;
    Some((get("x-forwarded-proto").as_deref() == Some("https"), host))
}

/// The app's link with this server's own address in it (`...?server=wss://host/ws`), so the
/// room opens on this server whatever server the app has in its settings.
fn with_server(href: &str, own: Option<&(bool, String)>) -> String {
    let Some((https, host)) = own else { return href.into() };
    let ws = if *https { "wss" } else { "ws" };
    let sep = if href.contains('?') { '&' } else { '?' };
    format!("{href}{sep}server={}", percent_encode(&format!("{ws}://{host}/ws")))
}

/// A temporary room's invite (`/t/CODE?title=...`): the same page with its end time, or a
/// note that it has ended. A code this server did not sign is no invite.
async fn temp_invite_page(
    headers: axum::http::HeaderMap,
    State(server): State<Arc<Server>>,
    axum::extract::Path(code): axum::extract::Path<String>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let clean = clean_code(&code);
    let Some(ends) = server.temp.as_ref().and_then(|k| k.check(&clean)) else {
        return (axum::http::StatusCode::NOT_FOUND, "no such invite").into_response();
    };
    let title = q.get("title").map(|t| t.trim().chars().take(MAX_TITLE_LEN).collect::<String>()).filter(|t| !t.is_empty());
    let href = match &title {
        Some(t) => format!("{clean}?title={}", percent_encode(t)),
        None => clean.clone(),
    };
    page(&server, &headers, 't', &href, &clean, Some(ends), title.as_deref())
}

/// Upper case letters and digits only, with the look-alike letters Crockford base32 reads
/// as digits.
fn clean_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            'U' => 'V',
            c => c,
        })
        .collect()
}

/// `kind`: 'j' or 't', as in the page's own address; `href`: the code, with its title if it has one.
fn page(server: &Server, headers: &axum::http::HeaderMap, kind: char, href: &str, code: &str, ends: Option<u64>, title: Option<&str>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let shown = code.as_bytes().chunks(4).map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("-");
    let ended = ends.is_some_and(|e| protocol::temp::now() >= e) || server.deleted(code);
    let own = own_address(headers);
    // The web app is an https page, which may not ask a server without it: no way there then.
    let link = own.as_ref().filter(|(https, _)| *https && !ended).map(|(_, host)| format!("https://{host}/{kind}/{shown}{}", href.strip_prefix(code).unwrap_or_default()));
    let html = INVITE_PAGE
        .replace("{WEB}", &link.as_ref().map(|l| format!("{WEB_APP}{}", percent_encode(l))).unwrap_or_default())
        .replace("{QRJS}", QR_JS)
        .replace("{ENDS}", &ends.unwrap_or(0).to_string())
        .replace("{ENDED}", if ended { "1" } else { "0" })
        .replace("{HREF}", &with_server(href, own.as_ref()))
        .replace("{SHOWN}", &shown)
        .replace("{SOURCE}", &html_escape(server.source.get().map_or(SOURCE, String::as_str)))
        // Last: a title is the one value that could hold a placeholder's text.
        .replace("{TITLE}", &html_escape(title.unwrap_or("Backseat")));
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (axum::http::header::HeaderName::from_static("content-security-policy"), "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'"),
        ],
        html,
    )
        .into_response()
}

fn html_escape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            '&' => "&amp;".into(),
            '"' => "&quot;".into(),
            '\'' => "&#39;".into(),
            c => c.to_string(),
        })
        .collect()
}

/// For a query value: everything but unreserved ASCII as %XX of its UTF-8 bytes.
pub fn percent_encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Where the source code is.
const SOURCE: &str = "https://github.com/ArtemNA/backseat";

/// Draws the invite's QR code in the page (`qrSvg`).
const QR_JS: &str = include_str!("qr.js");

const INVITE_PAGE: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{TITLE}</title>
<style>
body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#1e1f22;color:#dbdee1;font:15px/1.5 "Segoe UI",system-ui,sans-serif}
main{max-width:420px;margin:16px;background:#313338;border-radius:12px;padding:28px;text-align:center}
h1{margin:0 0 6px;font-size:22px;color:#f2f3f5}
a.btn{display:inline-block;margin:18px 0 10px;padding:11px 22px;border-radius:8px;background:#3b6fd8;color:#fff;font-weight:600;text-decoration:none}
code{display:inline-block;margin-top:6px;padding:6px 10px;border-radius:6px;background:#1e1f22;color:#f2f3f5;font-size:18px;letter-spacing:.06em}
.link{display:flex;gap:6px;margin-top:8px}
.link input{flex:1;min-width:0;padding:8px 10px;border:0;border-radius:6px;background:#1e1f22;color:#f2f3f5;font:13px ui-monospace,Consolas,monospace}
.link button{padding:8px 12px;border:0;border-radius:6px;background:#4e5058;color:#fff;font-weight:600;cursor:pointer}
#qr svg{display:block;width:216px;max-width:100%;margin:18px auto 8px;border-radius:8px}
small{display:block;margin-top:12px;color:#949ba4}
p{margin:6px 0;color:#b5bac1}
a{color:#8fa8ff}
[hidden]{display:none!important}
</style></head>
<body><main>
<h1 id="h">{TITLE}</h1>
<p id="lead">You are invited to a room.</p>
<p id="until"></p>
<a class="btn" id="open" href="backseat://join/{HREF}">Open in Backseat</a>
<p id="manual">No app or nothing happens? In Backseat press “+”, choose “I have an invite” and paste this link:</p>
<div class="link" id="linkrow"><input id="link" readonly><button id="copy" type="button">Copy</button></div>
<p id="get" hidden><a id="getlink" href="{WEB}"></a></p>
<div id="qr" hidden><p id="qrnote"></p></div>
<small id="codeline"><span id="codenote">The code alone works only if your app already uses this server:</span> <code id="code">{SHOWN}</code></small>
<small><a id="source" href="{SOURCE}">Source code</a></small>
</main>
<script>
{QRJS}
var ENDS={ENDS},ENDED={ENDED};
var L={en:["You are invited to a room.","Open in Backseat","No app or nothing happens? In Backseat press “+”, choose “I have an invite” and paste this link:","A temporary room, open until ","This temporary room has ended.","Copy","Copied","The code alone works only if your app already uses this server:",
"On a phone: in Backseat press “+”, “Scan a QR code”.","Open in the browser","Backseat did not open? Copy this link and paste it there: press “+”, then “Invite link or code”.","Copy this link, open Backseat from the Home Screen, press “+” and paste it into “Invite link or code”.","No Backseat on this device yet?","Backseat on Windows: press “+”, choose “I have an invite” and paste this link:","Source code"],
uk:["Вас запрошують у кімнату.","Відкрити в Backseat","Немає застосунку або нічого не сталося? У Backseat натисніть «+», виберіть «У мене є запрошення» і вставте це посилання:","Тимчасова кімната, відкрита до ","Ця тимчасова кімната завершилася.","Копіювати","Скопійовано","Сам код підійде, лише якщо ваш застосунок уже на цьому сервері:",
"На телефоні: у Backseat натисніть «+», «Сканувати QR-код».","Відкрити в браузері","Backseat не відкрився? Скопіюйте це посилання і вставте там: «+», поле «Посилання або код запрошення».","Скопіюйте це посилання, відкрийте Backseat з початкового екрана, натисніть «+» і вставте його в поле «Посилання або код запрошення».","Ще немає Backseat на цьому пристрої?","Backseat на Windows: натисніть «+», виберіть «У мене є запрошення» і вставте це посилання:","Вихідний код"],
ru:["Вас приглашают в комнату.","Открыть в Backseat","Нет приложения или ничего не произошло? В Backseat нажмите «+», выберите «У меня есть приглашение» и вставьте эту ссылку:","Временная комната, открыта до ","Эта временная комната завершилась.","Копировать","Скопировано","Сам код подойдёт, только если ваше приложение уже на этом сервере:",
"На телефоне: в Backseat нажмите «+», «Сканировать QR-код».","Открыть в браузере","Backseat не открылся? Скопируйте эту ссылку и вставьте там: «+», поле «Ссылка или код приглашения».","Скопируйте эту ссылку, откройте Backseat с экрана «Домой», нажмите «+» и вставьте её в поле «Ссылка или код приглашения».","Ещё нет Backseat на этом устройстве?","Backseat на Windows: нажмите «+», выберите «У меня есть приглашение» и вставьте эту ссылку:","Исходный код"]};
var lang=(navigator.language||"").slice(0,2),l=L[lang]||L.en,$=function(i){return document.getElementById(i)};
$("lead").textContent=l[0];$("open").textContent=l[1];$("manual").textContent=l[2];$("copy").textContent=l[5];$("codenote").textContent=l[7];
// The page's own address: it names this server, so an app set to another (or none) still finds the room.
$("link").value=location.href;
$("copy").onclick=function(){var t=$("link");t.select();var ok=function(){$("copy").textContent=l[6]};if(navigator.clipboard){navigator.clipboard.writeText(t.value).then(ok,function(){document.execCommand("copy");ok()})}else{document.execCommand("copy");ok()}};
if(ENDS){$("until").textContent=l[3]+new Date(ENDS*1000).toLocaleString(navigator.language||undefined,{dateStyle:"medium",timeStyle:"short"});}
// An iPad says it is a Mac; a Mac has no touch screen.
var ua=navigator.userAgent,web="{WEB}",app="backseat://join/{HREF}",win=/Windows/.test(ua),android=/Android/.test(ua),ios=/iPhone|iPad|iPod/.test(ua)||(/Macintosh/.test(ua)&&navigator.maxTouchPoints>1);
// The room's secret, after the "#": browsers send it to no server, so what goes further is made here.
var k=/^#k=([0-9A-Za-z]{26})$/.exec(location.hash);
if(k){
  app+=(app.indexOf("?")<0?"?":"&")+"k="+k[1];
  if(web)web+=encodeURIComponent((web.indexOf("%3F")<0?"":"&")+k[0]);
  $("open").href=app;$("getlink").href=web;
  // Who comes by the code alone has to be let in.
  $("codeline").hidden=true;
}
// (None for a link longer than a code holds.)
var qr=web&&qrSvg(decodeURIComponent(web.slice(web.indexOf("#join=")+6)));
if(qr)$("qr").insertAdjacentHTML("afterbegin",qr);
$("qrnote").textContent=l[8];$("getlink").textContent=l[12];$("source").textContent=l[14];
$("qr").hidden=!qr||android||ios;
if(!win){
  $("open").href=web;$("open").hidden=!web||ios;$("open").textContent=android?l[1]:l[9];
  $("manual").textContent=!web?l[2]:ios?l[11]:android?l[10]:l[13];
  $("get").hidden=!web||!ios;
}
if(ENDED){$("lead").textContent=l[4];["until","open","manual","linkrow","codeline","qr","get"].forEach(function(i){$(i).hidden=true});}
else if(win)setTimeout(function(){location.href=app},300);
</script>
</body></html>
"##;

async fn upgrade(ws: WebSocketUpgrade, RawQuery(query): RawQuery, socket: Option<axum::Extension<ConnectInfo<SocketAddr>>>, headers: axum::http::HeaderMap, State(server): State<Arc<Server>>) -> axum::response::Response {
    use axum::response::IntoResponse;
    if server.connections.load(Ordering::SeqCst) >= server.cfg.max_connections {
        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, "server is full").into_response();
    }
    let who = server.open.get().and_then(|o| o.who(&headers, socket.map(|s| s.0 .0.ip())));
    let ours = server.open.get().is_none_or(|o| o.from_ours(&headers));
    let Some(place) = Place::new(&server, who, ours, false) else {
        return (axum::http::StatusCode::TOO_MANY_REQUESTS, "too many connections from this address").into_response();
    };
    // A frame's header names its length and the reader reserves that much at once: without
    // this limit (16 MiB by default) a 14-byte header made the server hold 16 MiB.
    let ws = ws.max_message_size(MAX_PAYLOAD_LEN * 2);
    let ws = ws.max_frame_size(MAX_PAYLOAD_LEN * 2);
    if query.is_some_and(|q| q.split('&').any(|p| p == protocol::many::ASK)) {
        return ws.on_upgrade(move |socket| many::many(server, socket, place));
    }
    ws.on_upgrade(move |socket| async move {
        let _open = Open::new(&server, |s| &s.connections);
        let (sink, stream) = socket.split();
        session(server, sink, stream, place).await
    })
}

/// Who is at the other end of a connection, for each line of it too.
struct Place {
    /// Whose it is, where that is asked (`open`).
    who: Option<IpAddr>,
    /// Not from another site's page (`open::Open::from_ours`).
    ours: bool,
    _held: Option<open::Held>,
}

impl Place {
    /// None: that address holds as many connections, or lines, as it may.
    fn new(server: &Server, who: Option<IpAddr>, ours: bool, line: bool) -> Option<Self> {
        let _held = match server.open.get() {
            Some(o) => Some(o.hold(who, line, Instant::now())?),
            None => None,
        };
        Some(Self { who, ours, _held })
    }
}

/// Counts an open connection, or a line of one, while it lives.
struct Open(Arc<Server>, fn(&Server) -> &AtomicUsize);

impl Open {
    fn new(server: &Arc<Server>, of: fn(&Server) -> &AtomicUsize) -> Self {
        of(server).fetch_add(1, Ordering::SeqCst);
        Self(server.clone(), of)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        (self.1)(&self.0).fetch_sub(1, Ordering::SeqCst);
    }
}

/// One client connection, or one line of it (`many`): Join first, then messages until close or silence.
async fn session<S, R, E>(server: Arc<Server>, mut sink: S, mut stream: R, place: Place)
where
    S: Sink<Message> + Unpin + Send + 'static,
    R: Stream<Item = Result<Message, E>> + Unpin,
{
    let server = &server;
    let (raw, mut rx) = mpsc::unbounded_channel::<(String, bool)>();
    let tx = Outbox { tx: raw, queued: Arc::new(AtomicUsize::new(0)), overflow: Arc::new(tokio::sync::Notify::new()), follows: Arc::default() };
    let cfg = server.cfg;

    // Writer task: queued server messages and periodic pings.
    let queued = tx.queued.clone();
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(cfg.ping_interval);
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some((text, last)) => {
                        let n = text.len();
                        let sent = sink.send(Message::Text(text.into())).await;
                        queued.fetch_sub(n, Ordering::SeqCst);
                        // One that took no message takes no goodbye either (`many`'s lines panic at it).
                        if sent.is_err() {
                            return;
                        }
                        if last {
                            break;
                        }
                    }
                    None => break,
                },
                _ = ping.tick() => if sink.send(Message::Ping(Vec::new().into())).await.is_err() { return },
            }
        }
        if sink.send(Message::Close(None)).await.is_ok() {
            let _ = sink.close().await;
        }
    });

    let mut id: Option<PeerId> = None;
    let mut conn = 0u64;
    let mut max_msgs = MAX_MSGS_PER_SEC;
    // Left on purpose (ClientMsg::Leave): no place kept.
    let mut left = false;
    // Set by the first Alive: from then on only the client's own messages prove it is
    // there, since a proxy may answer our pings for a client that is gone.
    let mut heartbeat = false;
    let mut last_text = tokio::time::Instant::now();
    let opened = tokio::time::Instant::now();
    // For making a room (`create`), and whether one was ever given here.
    let (mut task, mut making) = (None, false);
    // Messages in the current second.
    let (mut second, mut in_second) = (tokio::time::Instant::now(), 0u32);
    let overflow = tx.overflow.clone();
    loop {
        // Any frame, including the pong to our ping, proves the client is alive.
        let next = tokio::select! {
            n = tokio::time::timeout(cfg.idle_timeout, stream.next()) => n,
            _ = overflow.notified() => {
                eprintln!("connection {}: too much queued for it, cut off", id.map_or("(not joined)".to_string(), |i| i.to_string()));
                break;
            }
        };
        let frame = match next {
            Ok(Some(Ok(f))) => f,
            _ => break,
        };
        if heartbeat && last_text.elapsed() > cfg.idle_timeout {
            break;
        }
        // Pings and pongs keep a connection open, but not one that never joins.
        if id.is_none() && opened.elapsed() > if making { MAKE_WITHIN } else { JOIN_WITHIN } {
            break;
        }
        if second.elapsed() >= Duration::from_secs(1) {
            (second, in_second) = (tokio::time::Instant::now(), 0);
        }
        in_second += 1;
        if in_second > max_msgs {
            eprintln!("connection {}: more than {max_msgs} messages a second, cut off", id.map_or("(not joined)".to_string(), |i| i.to_string()));
            break;
        }
        let text = match frame {
            Message::Text(t) => t,
            Message::Close(_) => break,
            Message::Binary(_) => {
                tx.send(ServerMsg::Error { message: "binary frames are not accepted".into() });
                continue;
            }
            _ => continue,
        };
        last_text = tokio::time::Instant::now();
        server.bytes_in.fetch_add(text.len() as u64, Ordering::Relaxed);
        let msg = match protocol::parse_client(&text) {
            Ok(m) => m,
            Err(e) => {
                tx.send(ServerMsg::Error { message: format!("bad message: {e}") });
                continue;
            }
        };
        match (id, msg) {
            (Some(_), ClientMsg::Alive) => heartbeat = true,
            (_, ClientMsg::Leave) => {
                left = true;
                break;
            }
            (None, ClientMsg::Create { answer, locked }) => {
                let made = server.create(&place, &mut task, answer, locked);
                making |= task.is_some();
                tx.send(made.unwrap_or_else(|message| ServerMsg::Error { message }));
            }
            (_, ClientMsg::Lock { room, key, lock }) => {
                let done = server.lock(place.who, room, &key, lock);
                if done.is_ok() {
                    server.told().await;
                }
                tx.send(done.unwrap_or_else(|message| ServerMsg::Error { message }));
            }
            (None, ClientMsg::Join { room, name, title, resume, pass, hidden, lock, back, tried }) => match server.enter(tried.as_deref(), place.who, room.clone(), name, title, resume, &pass, hidden, lock.as_deref(), back, tx.clone()) {
                Ok((new_id, c)) => {
                    if service::kind(&room).is_some() {
                        max_msgs = service::MAX_MSGS_PER_SEC;
                    }
                    id = Some(new_id);
                    conn = c;
                }
                Err(why) => tx.send(why),
            },
            (None, _) => {
                tx.send(ServerMsg::Error { message: "join first".into() });
            }
            (Some(me), m) => {
                if let Some(e) = server.handle(me, m) {
                    tx.send(ServerMsg::Error { message: e });
                }
            }
        }
    }
    // Nothing more is taken: whoever hands a line its messages does not wait for that.
    drop(stream);
    // STREAMER_DEBUG_NO_RESUME drops a broken peer at once, as before: the spoiled variant.
    match id {
        Some(me) if left || std::env::var_os("STREAMER_DEBUG_NO_RESUME").is_some() => server.leave(me),
        Some(me) => server.broke(me, conn),
        None => {}
    }
    drop(tx);
    let _ = writer.await;
}

/// Serves until the process ends.
pub async fn serve(listener: tokio::net::TcpListener, server: Arc<Server>) -> std::io::Result<()> {
    tokio::spawn(Server::keep_list(Arc::downgrade(&server)));
    tokio::spawn(Server::keep_locks(Arc::downgrade(&server)));
    tokio::spawn(Server::keep_group(Arc::downgrade(&server)));
    if let Some(relay) = &server.relay {
        tokio::spawn(Server::watch_relay(Arc::downgrade(&server), relay.clone()));
    }
    axum::serve(listener, server.router().into_make_service_with_connect_info::<SocketAddr>()).await
}
