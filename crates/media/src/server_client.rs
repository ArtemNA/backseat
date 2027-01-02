//! Blocking client for the signaling server. A thread for each room sends its queued messages and
//! reads what comes; all rooms on a server share one WebSocket where it can do that (`lines`).
//!
//! A broken connection is not the end: the thread reconnects and takes our place back with the
//! token from Welcome (`Join::resume`), so our id stays and nobody in the room is told we left.
//! Direct streams, voice and chat never pass through the server and go on meanwhile, however long
//! it is away; a friend's stream ended (and the app crashed) when the hosting's TLS connection
//! broke once. Only a server that is there and no longer has our place ends it.

use crate::group::Way;
use crate::lines::{dial, Conn, Got};
use crate::platform::wait::{channel, Bell, Sender};
use crate::signal::Outbox;
use protocol::{Back, ClientMsg, PeerId, PeerInfo, Resume, ServerMsg};
use std::collections::VecDeque;
use std::net::TcpStream;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::WebSocket;

pub(crate) type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

/// The server keeps the place of a broken connection for 20 s. For this long we try often; a
/// message to someone that waited longer says nothing any more, and a refusal later is final if we
/// have a link with nobody.
const RESUME_FOR: Duration = Duration::from_secs(15);
/// How long a join waits for servers that are starting.
const STARTING_FOR: Duration = Duration::from_secs(15);
/// With no server for longer than this we go on only while a link with someone is up (`linked`).
const OUTAGE: Duration = Duration::from_secs(600);

/// So long after a server went silent the user is asked whether to go to another (`group::Another`).
const ASKED_AFTER: Duration = Duration::from_secs(8);

/// How long until the next try, `gone` after the break. Not the same for all: everybody's
/// connection breaks at once when a server goes down.
fn pause(gone: Duration) -> Duration {
    use std::hash::BuildHasher;
    let ms = match gone {
        g if g < RESUME_FOR => return Duration::from_millis(700),
        g if g < Duration::from_secs(60) => 2000,
        _ => 4000,
    };
    Duration::from_millis(ms + std::hash::RandomState::new().hash_one(gone) % 1000)
}

/// The TCP socket under a plain or TLS WebSocket stream.
pub(crate) fn tcp(s: &mut MaybeTlsStream<TcpStream>) -> Option<&mut TcpStream> {
    match s {
        MaybeTlsStream::Plain(t) => Some(t),
        MaybeTlsStream::NativeTls(t) => Some(t.get_mut()),
        _ => None,
    }
}

/// Reads (and drops) what still comes until the other side closes, 1 s at most. A socket
/// closed with something unread is reset, and the reset takes away what the server had not
/// read yet, our Leave too: it then kept our place, a ghost of us in the room, for 20 s
/// (4 of 16 quick restarts, 2026-12-24).
pub(crate) fn read_out(s: &mut TcpStream) {
    use std::io::Read;
    let until = Instant::now() + Duration::from_secs(1);
    let mut buf = [0u8; 4096];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || s.set_read_timeout(Some(left)).is_err() || !matches!(s.read(&mut buf), Ok(n) if n > 0) {
            return;
        }
    }
}

pub(crate) struct Welcomed {
    id: PeerId,
    peers: Vec<PeerInfo>,
    title: Option<String>,
    token: Option<String>,
    relay: Option<protocol::relay::Rules>,
    can_hide: bool,
    can_create: Option<bool>,
    restored: bool,
    /// The other servers of its group (`group`).
    pub others: Vec<String>,
}

/// Why there is no place for us.
pub(crate) enum No {
    /// The server said so.
    Refused(String),
    /// It was not reached, said nothing, or cannot say yet.
    Server(String),
    /// The room is on the server at this address.
    Elsewhere(String),
    /// It is on another host, or may be, which the user has not agreed to (`group::Another`): the whole error.
    Asks(String),
}

impl From<No> for String {
    fn from(n: No) -> Self {
        match n {
            No::Refused(m) => format!("server refused join: {m}"),
            No::Server(e) => e,
            No::Elsewhere(to) => format!("the room is on another server, {to}"),
            No::Asks(e) => e,
        }
    }
}

impl From<String> for No {
    fn from(e: String) -> Self {
        No::Server(e)
    }
}

/// Connects and sends `join`; returns the socket and the server's Welcome.
/// How long the TCP connect may take, and then each read or write of the TLS and WebSocket
/// handshakes and of the Welcome.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The WebSocket to `url`, with every step bounded: a server that took the TCP connection
/// and said nothing hung tungstenite::connect for good, and with it every later join.
pub(crate) fn open(url: &str) -> Result<Ws, String> {
    use std::net::ToSocketAddrs;
    let uri: tungstenite::http::Uri = url.parse().map_err(|e| format!("bad server address: {e}"))?;
    let host = uri.host().ok_or("no host in the server address")?.trim_start_matches('[').trim_end_matches(']');
    let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("wss") { 443 } else { 80 });
    let mut last = String::from("no address");
    for addr in (host, port).to_socket_addrs().map_err(|e| e.to_string())? {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(s) => {
                s.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok();
                s.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).ok();
                return tungstenite::client_tls(url, s).map(|(ws, _)| ws).map_err(|e| e.to_string());
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

pub(crate) fn connect(url: &str, join: &ClientMsg, bell: &Bell) -> Result<(Conn, Welcomed), No> {
    let mut conn = dial(url, &join.to_json(), bell)?;
    // A server that keeps talking but never welcomes us is no server either.
    let until = Instant::now() + HANDSHAKE_TIMEOUT;
    let w = loop {
        if Instant::now() > until {
            return Err(No::Server(format!("no welcome from {url}")));
        }
        match conn.read()? {
            Got::Text(t) => match protocol::parse_server(&t)? {
                ServerMsg::Welcome { id, peers, title, token, relay, can_hide, can_create, restored, others, .. } => break Welcomed { id, peers, title, token, relay, can_hide, can_create, restored, others },
                ServerMsg::Moved { to } => return Err(No::Elsewhere(to)),
                ServerMsg::Error { message } if message == protocol::temp::STARTING || message == protocol::LEAVING => return Err(No::Server(message)),
                ServerMsg::Error { message } => return Err(No::Refused(message)),
                _ => continue,
            },
            Got::Other => continue,
            Got::Nothing => conn.wait(bell, until),
        }
    };
    conn.no_waiting()?;
    Ok((conn, w))
}

/// The old way: reads wait 1 ms for data (a socket read timeout) instead of a socket that
/// does not block. Tests only (the spoiled variant).
pub(crate) fn read_timeouts() -> bool {
    static OLD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OLD.get_or_init(|| std::env::var_os("STREAMER_DEBUG_SIGNALING_READ_TIMEOUT").is_some())
}

/// A send that could not go out at once on a socket that does not block is queued (it goes
/// with the next flush): not a failure.
pub(crate) fn queued(r: Result<(), tungstenite::Error>) -> Result<(), tungstenite::Error> {
    match r {
        Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
        r => r,
    }
}

/// Why `pump` returned.
enum End {
    /// We left on purpose, or nobody uses the client any more.
    Left,
    /// The connection broke.
    Broken,
    /// The room went to the server at this address, and our place with it.
    Moved(String),
    /// Nobody reads server messages any more.
    Gone,
}

/// What our place is like on the server, for one that makes it anew (`Join::back`).
#[derive(Default)]
struct Place(Back);

impl Place {
    fn sent(&mut self, m: &ClientMsg) {
        match m {
            ClientMsg::SetStreaming { streaming, about } => (self.0.streaming, self.0.about) = (*streaming, about.clone()),
            ClientMsg::Relay => self.0.relay = true,
            _ => {}
        }
    }
}

/// What we are to send.
struct Out {
    rx: mpsc::Receiver<ClientMsg>,
    /// Asked for while there was no server, since when.
    waiting: VecDeque<(Instant, ClientMsg)>,
    place: Place,
}

impl Out {
    fn next(&mut self) -> Result<ClientMsg, mpsc::TryRecvError> {
        self.waiting.pop_front().map_or_else(|| self.rx.try_recv(), |(_, m)| Ok(m))
    }

    /// Takes what is asked for while there is no server. True: we are to leave.
    fn wait(&mut self) -> bool {
        let over = loop {
            match self.rx.try_recv() {
                Ok(m) => self.waiting.push_back((Instant::now(), m)),
                Err(e) => break e == mpsc::TryRecvError::Disconnected,
            }
        };
        // Offers and pings of a while ago; the session says anew what still holds.
        self.waiting.retain(|(at, m)| at.elapsed() < RESUME_FOR || !matches!(m, ClientMsg::Signal { .. }));
        over || self.waiting.iter().any(|(_, m)| *m == ClientMsg::Leave)
    }
}

/// Moves messages both ways until the connection ends.
/// Nothing back this long (we ping every second; a proxy in front of the server may answer
/// for it, and it may also keep the server's own pings from us): the link is dead even if
/// the socket says nothing. A proxy once passed nothing for ~25 s while the socket stayed open;
/// the server freed our place after its 20 s and we learned of it only then.
pub(crate) const SILENT_FOR: Duration = Duration::from_secs(6);

fn pump(conn: &mut Conn, bell: &Bell, out: &mut Out, in_tx: &mpsc::Sender<ServerMsg>, break_at: &mut Option<Instant>, keep_place: &std::sync::atomic::AtomicBool, rtt_ms: &std::sync::atomic::AtomicU64) -> End {
    let mut alive = Instant::now() - Duration::from_secs(1);
    loop {
        // A new connection: the last one's round trip says nothing about it.
        rtt_ms.store(conn.rtt_ms(), std::sync::atomic::Ordering::Relaxed);
        if conn.silent() {
            eprintln!("signaling: nothing from the server for {} s, reconnecting", SILENT_FOR.as_secs());
            conn.cut();
            return End::Broken;
        }
        // Closed with no Leave: the server keeps our place for its grace (20 s), so coming
        // back soon takes it again (`close_keeping_place`).
        if keep_place.load(std::sync::atomic::Ordering::SeqCst) {
            conn.close();
            return End::Left;
        }
        // Test only: STREAMER_DEBUG_SIGNALING_BREAK_AT cuts the connection once, as a
        // broken TLS session did.
        if break_at.is_some_and(|t| Instant::now() >= t) {
            *break_at = None;
            eprintln!("signaling: test: cutting the connection");
            conn.cut();
        }
        // Proves to the server that we are here; see ClientMsg::Alive. The ping beside it is
        // answered by the server or the proxy before it: either way the link carries.
        if alive.elapsed() >= Duration::from_secs(1) {
            alive = Instant::now();
            let quiet = std::env::var_os("STREAMER_DEBUG_NO_ALIVE").is_some();
            if let Err(e) = if quiet { Ok(()) } else { conn.send(ClientMsg::Alive.to_json()).and_then(|()| conn.beat()) } {
                eprintln!("signaling: send failed: {e}");
                return End::Broken;
            }
        }
        loop {
            match out.next() {
                Ok(m) => {
                    let leave = m == ClientMsg::Leave;
                    if let Err(e) = conn.send(m.to_json()) {
                        eprintln!("signaling: send failed: {e}");
                        out.waiting.push_front((Instant::now(), m));
                        return if leave { End::Left } else { End::Broken };
                    }
                    out.place.sent(&m);
                    if leave {
                        conn.close();
                        return End::Left;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = conn.send(ClientMsg::Leave.to_json());
                    conn.close();
                    return End::Left;
                }
            }
        }
        match conn.read() {
            Ok(Got::Text(t)) => match protocol::parse_server(&t) {
                // A temporary room ended: the server drops us and keeps no place, so there
                // is nothing to reconnect to.
                Ok(ServerMsg::Error { message }) if message == protocol::temp::ENDED => {
                    eprintln!("signaling: the temporary room ended");
                    let _ = in_tx.send(ServerMsg::Error { message });
                    conn.close();
                    return End::Left;
                }
                Ok(ServerMsg::Moved { to }) => {
                    conn.close();
                    return End::Moved(to);
                }
                Ok(m) => {
                    if in_tx.send(m).is_err() {
                        return End::Gone;
                    }
                }
                Err(e) => eprintln!("signaling: bad server message: {e}"),
            },
            Ok(Got::Other) => {}
            // Until something comes, is to be sent, or the next Alive is due.
            Ok(Got::Nothing) => {
                let next = alive + Duration::from_secs(1);
                conn.wait(bell, break_at.map_or(next, |t| t.min(next)));
            }
            Err(e) => {
                eprintln!("signaling: {e}");
                return End::Broken;
            }
        }
    }
}

pub struct ServerClient {
    out: Sender<ClientMsg>,
    pub id: PeerId,
    pub peers: Vec<PeerInfo>,
    /// The room's display name from the server, if it has one.
    pub title: Option<String>,
    /// The relay (TURN) this room may use and what for, as the server said at the join.
    pub relay: Option<protocol::relay::Rules>,
    /// For taking this place back later, also from a new start of the app.
    pub resume: Option<Resume>,
    /// The join took back a place kept from an earlier start (`join_resuming`).
    pub resumed: bool,
    /// The server lets members hide (`ServerMsg::Welcome::can_hide`), as it said last.
    pub can_hide: Arc<std::sync::atomic::AtomicBool>,
    /// Whether we are to be hidden in the room, for when the place is taken back (`set_hidden`).
    hidden: Arc<std::sync::atomic::AtomicBool>,
    /// The connection broke and is being made again.
    pub reconnecting: Arc<std::sync::atomic::AtomicBool>,
    /// The latest round trip to the server (ms; 0 before one), for the UI.
    pub rtt_ms: Arc<std::sync::atomic::AtomicU64>,
    /// Set by `close_keeping_place`: the connection closes with no Leave.
    keep_place: Arc<std::sync::atomic::AtomicBool>,
    /// Whether a link with someone in the room is up (`OUTAGE`).
    linked: Arc<std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>>,
    /// While the connection is made again (`asks`).
    asks: Arc<std::sync::Mutex<Option<crate::group::Another>>>,
    thread: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl ServerClient {
    /// Connects, joins the room and returns the client plus the stream of server messages.
    /// A later Welcome on that stream means the connection broke and we took our place
    /// back: same id, its peers are the room as it is now.
    pub fn join(url: &str, room: &str, name: &str) -> Result<(Arc<Self>, mpsc::Receiver<ServerMsg>), String> {
        Self::join_titled(url, room, name, None)
    }

    /// Like `join`; `title` names the room if it is new.
    pub fn join_titled(url: &str, room: &str, name: &str, title: Option<&str>) -> Result<(Arc<Self>, mpsc::Receiver<ServerMsg>), String> {
        Self::join_resuming(url, room, name, title, None, false)
    }

    /// Like `join_titled`; `resume` takes back the place an earlier start of the app held
    /// (it closed without leaving: an update, a crash), so the room does not see us twice.
    /// The server gives a new place when that one is gone.
    /// `hidden`: we come in hidden (`protocol::PeerInfo::hidden`), where the server can do that.
    pub fn join_resuming(url: &str, room: &str, name: &str, title: Option<&str>, resume: Option<Resume>, hidden: bool) -> Result<(Arc<Self>, mpsc::Receiver<ServerMsg>), String> {
        Self::join_as(url, ClientMsg::Join { room: room.into(), name: name.into(), title: title.map(String::from), resume, pass: vec![], hidden: Some(hidden), lock: None, back: None, tried: None })
    }

    /// Joins a room of `protocol::service`; `pass`: the codes of our rooms on this server.
    pub fn join_service(url: &str, room: &str, name: &str, pass: Vec<String>) -> Result<(Arc<Self>, mpsc::Receiver<ServerMsg>), String> {
        Self::join_as(url, ClientMsg::Join { room: room.into(), name: name.into(), title: None, resume: None, pass, hidden: None, lock: None, back: None, tried: None })
    }

    /// `join`: a `ClientMsg::Join`.
    fn join_as(url: &str, mut join: ClientMsg) -> Result<(Arc<Self>, mpsc::Receiver<ServerMsg>), String> {
        // Rung for what we are to send, for what comes, and for our end.
        let bell = Bell::new();
        let mut way = Way::new(url).free(matches!(&join, ClientMsg::Join { room, .. } if protocol::service::kind(room).is_some()));
        let begun = Instant::now();
        let (mut conn, w) = loop {
            match way.enter(&join, &bell) {
                // It has just started, or the servers are finding out who takes the room.
                Err(No::Server(m)) if m == protocol::temp::STARTING && begun.elapsed() < STARTING_FOR => std::thread::sleep(Duration::from_millis(500)),
                r => break r?,
            }
        };
        let wanted = match &mut join {
            ClientMsg::Join { resume, .. } => resume.take().map(|r| r.id),
            _ => None,
        };
        let (id, token) = (w.id, w.token.clone());
        let can_hide = Arc::new(std::sync::atomic::AtomicBool::new(w.can_hide));
        let hidden = Arc::new(std::sync::atomic::AtomicBool::new(w.can_hide && matches!(join, ClientMsg::Join { hidden: Some(true), .. })));
        let (can, hide) = (can_hide.clone(), hidden.clone());
        let resumed = wanted == Some(id);
        let (out_tx, out_rx) = channel::<ClientMsg>(&bell);
        let (in_tx, in_rx) = mpsc::channel::<ServerMsg>();
        let reconnecting = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let again_flag = reconnecting.clone();
        let keep_place = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let keep = keep_place.clone();
        let rtt_ms: Arc<std::sync::atomic::AtomicU64> = Arc::default();
        let rtt = rtt_ms.clone();
        let linked: Arc<std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>> = Arc::default();
        let links = linked.clone();
        let asks: Arc<std::sync::Mutex<Option<crate::group::Another>>> = Arc::default();
        let ask = asks.clone();
        let mut out = Out { rx: out_rx, waiting: VecDeque::new(), place: Place::default() };
        let mut title = w.title.clone();
        let mut break_at = std::env::var("STREAMER_DEBUG_SIGNALING_BREAK_AT")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|s| Instant::now() + Duration::from_secs(s));
        let thread = std::thread::Builder::new()
            .name("signaling".into())
            .spawn(move || loop {
                // Sent to another server: there at once.
                let mut at_once = false;
                match pump(&mut conn, &bell, &mut out, &in_tx, &mut break_at, &keep, &rtt) {
                    End::Left | End::Gone => {
                        conn.finish();
                        return;
                    }
                    End::Broken => {}
                    End::Moved(to) => {
                        eprintln!("signaling: the room goes to the server {}", crate::group::host(&to));
                        // (Not there without the user's word: then that is asked for at once.)
                        way.sent(&to);
                        at_once = true;
                    }
                }
                // A server older than 0.1.6 gives no token: nothing to resume.
                let Some(token) = token.clone() else { return };
                let ClientMsg::Join { room, name, title: asked, pass, hidden: knows, lock, .. } = join.clone() else { return };
                let back = Some(Back { only: true, ..out.place.0.clone() });
                let mut again = ClientMsg::Join { room, name, title: title.clone().or(asked), resume: Some(Resume { id, token }), pass, hidden: knows, lock, back, tried: None };
                let broke = Instant::now();
                let mut said = broke;
                let sent = at_once;
                again_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                let resumed = 'tries: loop {
                    let next = Instant::now() + if std::mem::take(&mut at_once) { Duration::ZERO } else { pause(broke.elapsed()) };
                    while Instant::now() < next {
                        std::thread::sleep(Duration::from_millis(50));
                        // Left meanwhile. The server may still have our place, and is told if it
                        // comes back soon.
                        if keep.load(std::sync::atomic::Ordering::SeqCst) || out.wait() && broke.elapsed() >= RESUME_FOR {
                            break 'tries None;
                        }
                    }
                    let alone = !links.get().is_some_and(|up| up());
                    if broke.elapsed() >= OUTAGE && alone {
                        eprintln!("signaling: no server for {} min and no link with anyone, giving up", broke.elapsed().as_secs() / 60);
                        break None;
                    }
                    // As it is by now.
                    if let ClientMsg::Join { hidden: Some(h), .. } = &mut again {
                        *h = hide.load(std::sync::atomic::Ordering::SeqCst);
                    }
                    let got = way.enter(&again, &bell);
                    *ask.lock().unwrap() = match &got {
                        // (Not for a server that is back in a moment.)
                        Err(No::Asks(e)) if sent || broke.elapsed() >= ASKED_AFTER => crate::group::another(e),
                        _ => None,
                    };
                    match got {
                        Ok((s, w)) if w.id == id => break Some((s, w)),
                        Ok((mut s, w)) => {
                            // A server before 0.6.1 that no longer had our place: this is a new member.
                            eprintln!("signaling: our place was gone (new id {}), giving up", w.id);
                            let _ = s.send(ClientMsg::Leave.to_json());
                            s.close();
                            break None;
                        }
                        Err(No::Refused(m)) if m == protocol::PLACE_GONE => {
                            eprintln!("signaling: our place is gone, giving up");
                            break None;
                        }
                        // The temporary room ended meanwhile: as in `pump`.
                        Err(No::Refused(message)) if message == protocol::temp::ENDED => {
                            eprintln!("signaling: the temporary room ended while we were away");
                            let _ = in_tx.send(ServerMsg::Error { message });
                            break None;
                        }
                        // Full for now, maybe, as everybody comes back: no reason to end a talk.
                        Err(No::Refused(m)) if broke.elapsed() >= RESUME_FOR && alone => {
                            eprintln!("signaling: refused ({m}), giving up");
                            break None;
                        }
                        Err(e) if broke.elapsed() < RESUME_FOR || said.elapsed() >= Duration::from_secs(60) => {
                            said = Instant::now();
                            eprintln!("signaling: reconnecting: {}", String::from(e));
                        }
                        Err(_) => {}
                    }
                };
                again_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                let Some((s, w)) = resumed else { return };
                eprintln!("signaling: reconnected after {} s, still peer {id}{}", broke.elapsed().as_secs(), if w.restored { ", on a server that did not know us" } else { "" });
                conn = s;
                title = w.title.clone().or(title);
                can.store(w.can_hide, std::sync::atomic::Ordering::SeqCst);
                let welcome = ServerMsg::Welcome { id, room: String::new(), peers: w.peers, title: w.title, token: w.token, relay: w.relay, can_hide: w.can_hide, can_create: w.can_create, restored: w.restored, others: vec![], sfu: None };
                if in_tx.send(welcome).is_err() {
                    return;
                }
            })
            .unwrap();
        let resume = w.token.clone().map(|token| Resume { id, token });
        Ok((Arc::new(Self { out: out_tx, id, peers: w.peers, title: w.title, relay: w.relay, resume, resumed, can_hide, hidden, reconnecting, rtt_ms, keep_place, linked, asks, thread: std::sync::Mutex::new(Some(thread)) }), in_rx))
    }

    /// A client with no server, for a direct session: what it is asked to send comes out of
    /// the returned receiver, for the direct link to carry.
    pub fn local(id: PeerId, peers: Vec<PeerInfo>) -> (Arc<Self>, mpsc::Receiver<ClientMsg>) {
        // (Its reader does not wait on a bell.)
        let (out, rx) = channel(&Bell::new());
        (Arc::new(Self { out, id, peers, title: None, relay: None, resume: None, resumed: false, can_hide: Arc::default(), hidden: Arc::default(), reconnecting: Arc::default(), rtt_ms: Arc::default(), keep_place: Arc::default(), linked: Arc::default(), asks: Arc::default(), thread: std::sync::Mutex::new(None) }), rx)
    }

    /// `up`: whether a link with someone in the room is up; without the server we go on for it.
    pub(crate) fn go_on_while(&self, up: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.linked.set(Box::new(up));
    }

    /// The server is gone, and only the user's word is missing to go on at another.
    pub fn asks(&self) -> Option<crate::group::Another> {
        self.asks.lock().unwrap().clone()
    }

    /// Closes the connection with no Leave: the server keeps our place for a while, and we
    /// still show in the room meanwhile (a room switched away from, where we did nothing).
    pub fn close_keeping_place(&self) {
        self.keep_place.store(true, std::sync::atomic::Ordering::SeqCst);
        self.out.ring();
    }

    pub fn send(&self, m: ClientMsg) {
        let _ = self.out.send(m);
    }

    #[cfg(test)]
    pub(crate) fn bell(&self) -> &Bell {
        self.out.bell()
    }

    /// Hides us in the room or shows us again, now and when the connection is made again.
    pub fn set_hidden(&self, hidden: bool) {
        self.hidden.store(hidden, std::sync::atomic::Ordering::SeqCst);
        self.send(ClientMsg::SetHidden { hidden });
    }

    /// The server cannot hide us after all.
    pub fn set_hidden_lost(&self) {
        self.hidden.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn hidden(&self) -> bool {
        self.hidden.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Leaves and waits up to `wait` for the message to go out: the app is about to exit,
    /// and a Leave that never left would keep our place (and our name in the room) for 20 s.
    pub fn leave_and_wait(&self, wait: Duration) {
        self.send(ClientMsg::Leave);
        let Some(t) = self.thread.lock().unwrap().take() else { return };
        let until = Instant::now() + wait;
        while !t.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// An outbox that delivers signaling messages to one peer through the server.
    pub fn to_peer(self: &Arc<Self>, peer: PeerId) -> Arc<dyn Outbox> {
        Arc::new(PeerOutbox { client: self.clone(), peer })
    }
}

struct PeerOutbox {
    client: Arc<ServerClient>,
    peer: PeerId,
}

impl Outbox for PeerOutbox {
    fn send(&self, kind: &str, payload: &str) {
        self.client.send(ClientMsg::Signal { to: self.peer, kind: kind.into(), payload: payload.into() });
    }
}

#[cfg(test)]
mod tests {
    /// A server that takes the TCP connection and says nothing: the join gives up within the
    /// handshake timeout (10 s) instead of hanging.
    #[test]
    fn a_silent_server_does_not_hang_the_join() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let held: Vec<_> = l.incoming().take(1).collect();
            std::thread::sleep(std::time::Duration::from_secs(60));
            drop(held);
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let join = protocol::ClientMsg::Join { room: "r".into(), name: "n".into(), title: None, resume: None, pass: vec![], hidden: None, lock: None, back: None, tried: None };
            let _ = tx.send(super::connect(&format!("ws://{addr}/ws"), &join, &super::Bell::new()).map(|_| ()).map_err(String::from));
        });
        let r = rx.recv_timeout(std::time::Duration::from_secs(15)).expect("the join still hangs after 15 s");
        assert!(r.is_err());
    }

    /// A server slow to read, with something on its way to us as we leave: our Leave still
    /// gets there.
    #[test]
    fn a_leave_reaches_a_busy_server() {
        use protocol::{ClientMsg, ServerMsg};
        use tungstenite::Message;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut ws = tungstenite::accept(l.accept().unwrap().0).unwrap();
            ws.read().unwrap();
            let welcome = ServerMsg::Welcome { id: 1, room: "r".into(), peers: vec![], title: None, token: None, relay: None, can_hide: false, can_create: None, restored: false, others: vec![], sfu: None };
            for _ in 0..100 {
                let _ = ws.send(Message::Text(welcome.to_json().into()));
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
            loop {
                match ws.read() {
                    Ok(Message::Text(t)) if matches!(protocol::parse_client(&t), Ok(ClientMsg::Leave)) => return Ok(()),
                    Ok(_) => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
        });
        let (client, _rx) = super::ServerClient::join(&format!("ws://{addr}/ws"), "r", "n").unwrap();
        client.leave_and_wait(std::time::Duration::from_secs(2));
        assert_eq!(server.join().unwrap(), Ok(()));
    }
}

#[cfg(test)]
mod wss {
    /// STREAMER_TEST_WSS=wss://host/ws: the TLS handshake through `open` (no join).
    #[test]
    #[ignore = "needs STREAMER_TEST_WSS"]
    fn opens_a_wss_server() {
        let url = std::env::var("STREAMER_TEST_WSS").expect("STREAMER_TEST_WSS");
        let t = std::time::Instant::now();
        let mut ws = super::open(&url).expect("wss handshake");
        eprintln!("wss open in {:?}", t.elapsed());
        let _ = ws.close(None);
    }
}
