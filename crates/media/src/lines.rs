//! All our rooms on a server over one connection (`protocol::many`): a room's `Conn` is a line of it,
//! or a connection of its own to a server that knows no lines.
//!
//! The first room asked for opens the connection and sends its `Join` at once, which any server takes;
//! what comes first then tells which kind of server it is. Rooms asked for meanwhile wait for that.
//! A break ends every line, and each room takes its place back by itself (`server_client`): the first
//! one to try opens the next connection for all.

use crate::platform::wait::{channel, Bell, Sender, Watch};
use crate::server_client::{open, queued, read_out, read_timeouts, tcp, Ws, HANDSHAKE_TIMEOUT, SILENT_FOR};
use protocol::many::{read, write, ASK, HELLO, MAX_LINES};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tungstenite::Message;

/// A server that knew no lines is asked again after this long: it may have been updated.
const ASK_AGAIN: Duration = Duration::from_secs(600);
/// How long the end of a line waits for the server to say that it heard it.
const HEARD_WITHIN: Duration = Duration::from_secs(1);
/// A closed line the server never answered for is forgotten after this long.
const FORGET_AFTER: Duration = Duration::from_secs(5);

/// Frames to the server in one second. It cuts off a connection with more than 1200 in a second of its
/// own, which two of ours may share; many rooms greeting everyone at the start came to that.
const PER_SECOND: usize = 500;

/// A room's way to its server.
pub(crate) enum Conn {
    Own(Own),
    Line(Line),
}

pub(crate) enum Got {
    Text(String),
    /// Something that is not for us; there may be more.
    Other,
    /// Nothing to read now: time to `wait`.
    Nothing,
}

impl Conn {
    pub fn send(&mut self, text: String) -> Result<(), String> {
        match self {
            Conn::Own(o) => queued(o.ws.send(Message::Text(text.into()))).map_err(|e| e.to_string()),
            Conn::Line(l) => l.send(text),
        }
    }

    pub fn read(&mut self) -> Result<Got, String> {
        match self {
            Conn::Own(o) => o.read(),
            Conn::Line(l) => l.read(),
        }
    }

    /// Asks the server for a sign of life, each second. A shared connection does so by itself.
    pub fn beat(&mut self) -> Result<(), String> {
        match self {
            Conn::Own(o) => {
                o.pulse.beat();
                queued(o.ws.send(Message::Ping(Vec::new().into()))).map_err(|e| e.to_string())
            }
            Conn::Line(_) => Ok(()),
        }
    }

    /// Nothing came for too long (`SILENT_FOR`). A shared connection sees to that by itself.
    pub fn silent(&self) -> bool {
        matches!(self, Conn::Own(o) if o.pulse.silent())
    }

    /// The latest round trip to the server, ms; 0: none yet.
    pub fn rtt_ms(&self) -> u64 {
        match self {
            Conn::Own(o) => o.pulse.rtt_ms,
            Conn::Line(l) => l.hub.rtt_ms.load(Ordering::Relaxed),
        }
    }

    /// Reads wait no more, from the Welcome on: `wait` does.
    pub fn no_waiting(&mut self) -> Result<(), String> {
        if let Conn::Own(o) = self {
            o.watch = no_waiting(&mut o.ws)?;
        }
        Ok(())
    }

    /// Sleeps until there may be something to read, `bell` (the one it was dialed with) rings, or `until`.
    pub fn wait(&self, bell: &Bell, until: Instant) {
        match self {
            // Its reads wait by themselves.
            Conn::Own(Own { watch: None, .. }) => {}
            Conn::Own(o) => bell.wait(o.watch.as_ref(), until.min(o.pulse.silent_at())),
            Conn::Line(_) => bell.wait(None, until),
        }
    }

    /// Cuts the connection, for every line on it.
    pub fn cut(&mut self) {
        match self {
            Conn::Own(o) => cut(&mut o.ws),
            Conn::Line(l) => {
                l.hub.cut.store(true, Ordering::SeqCst);
                l.hub.to.ring();
            }
        }
    }

    /// Ends it. What was sent before goes out first (`finish` waits for that).
    pub fn close(&mut self) {
        match self {
            Conn::Own(o) => {
                let _ = o.ws.close(None);
                let _ = o.ws.flush();
            }
            Conn::Line(l) => l.close(),
        }
    }

    /// Waits, for a second or so, until the server has what was sent.
    pub fn finish(mut self) {
        match &mut self {
            Conn::Own(o) => {
                o.watch = None;
                finish(&mut o.ws);
            }
            Conn::Line(l) => {
                l.close();
                let until = Instant::now() + HEARD_WITHIN;
                while l.rx.recv_timeout(until.saturating_duration_since(Instant::now())).is_ok() {}
            }
        }
    }
}

/// When a connection was last heard, and how quick it answers.
struct Pulse {
    heard: Instant,
    /// The oldest ping with no answer (pongs answer in order).
    ping_at: Option<Instant>,
    rtt_ms: u64,
}

impl Pulse {
    fn new() -> Self {
        Self { heard: Instant::now(), ping_at: None, rtt_ms: 0 }
    }

    /// A ping goes out. One never answered is let go.
    fn beat(&mut self) {
        if self.ping_at.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.ping_at = Some(Instant::now());
        }
    }

    /// A frame came.
    fn heard(&mut self, pong: bool) {
        self.heard = Instant::now();
        // STREAMER_DEBUG_NO_SERVER_RTT: never measured (the spoiled variant).
        if let Some(at) = self.ping_at.take_if(|_| pong).filter(|_| std::env::var_os("STREAMER_DEBUG_NO_SERVER_RTT").is_none()) {
            self.rtt_ms = (at.elapsed().as_millis() as u64).max(1);
        }
    }

    fn silent(&self) -> bool {
        Instant::now() >= self.silent_at()
    }

    fn silent_at(&self) -> Instant {
        self.heard + SILENT_FOR
    }
}

/// A connection for one room alone.
pub(crate) struct Own {
    /// From `no_waiting` on. (Before `ws`: it goes first.)
    watch: Option<Watch>,
    ws: Ws,
    /// Read while it was not known yet whether the server knows lines.
    first: Option<String>,
    pulse: Pulse,
}

impl Own {
    fn read(&mut self) -> Result<Got, String> {
        if let Some(t) = self.first.take() {
            return Ok(Got::Text(t));
        }
        take(&mut self.ws, &mut self.watch, &mut self.pulse)
    }
}

/// The next frame, if one is there. Whatever comes proves that the connection carries.
fn take(ws: &mut Ws, watch: &mut Option<Watch>, pulse: &mut Pulse) -> Result<Got, String> {
    match ws.read() {
        Ok(Message::Close(f)) => Err(format!("server closed the connection: {f:?}")),
        Ok(m) => {
            pulse.heard(matches!(m, Message::Pong(_)));
            Ok(match m {
                Message::Text(t) => Got::Text(t.to_string()),
                _ => Got::Other,
            })
        }
        // On Windows a read that times out can also report ERROR_IO_PENDING (997);
        // treating it as a lost connection dropped a host after ~5 min of churn.
        Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) || e.raw_os_error() == Some(997) => {
            // Flushes a queued pong (or a send that waited), if any.
            let waits = matches!(ws.flush(), Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock);
            if let Some(w) = watch {
                w.sending(waits);
            }
            Ok(Got::Nothing)
        }
        Err(e) => Err(format!("connection lost: {e}")),
    }
}

/// From here the socket does not block: a read with nothing to read says so at once, and the
/// system wakes us when there is more, or something to send (`Bell::wait`). A wait that what we send
/// does not end would delay our pings one way only, which skews the clock estimate (a 10 ms read
/// timeout gave 0 ms "latency" in stage 2). Up to 0.6.1 the thread looked again every millisecond.
/// Before that the socket had a 1 ms read timeout instead, and on Windows a receive
/// cut short by its timeout leaves the connection "in an indeterminate state" (Microsoft,
/// SO_RCVTIMEO): it also reported ERROR_IO_PENDING, and the TLS session broke with
/// "The specified data could not be decrypted" every 10-40 minutes, for everyone
/// (2026-11-28 logs). STREAMER_DEBUG_SIGNALING_READ_TIMEOUT: that way, with no `Watch`.
fn no_waiting(ws: &mut Ws) -> Result<Option<Watch>, String> {
    let Some(s) = tcp(ws.get_mut()) else { return Err("a connection with no socket".into()) };
    if read_timeouts() {
        s.set_read_timeout(Some(Duration::from_millis(1))).ok();
        return Ok(None);
    }
    s.set_read_timeout(None).ok();
    s.set_write_timeout(None).ok();
    Watch::new(s).map(Some).map_err(|e| format!("cannot wait for the connection: {e}"))
}

fn cut(ws: &mut Ws) {
    if let Some(s) = tcp(ws.get_mut()) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

/// What is still queued (our Leave, the close) goes out before the socket does: it does not
/// block, so the last sends may have waited. Its `Watch` is gone by now.
fn finish(ws: &mut Ws) {
    if let Some(s) = tcp(ws.get_mut()) {
        let _ = s.set_nonblocking(false);
        let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
    }
    let _ = ws.flush();
    if let Some(s) = tcp(ws.get_mut()) {
        read_out(s);
    }
}

/// One room's line of a shared connection.
pub(crate) struct Line {
    hub: Arc<Hub>,
    n: u32,
    rx: mpsc::Receiver<String>,
    closed: bool,
}

impl Line {
    fn send(&self, text: String) -> Result<(), String> {
        self.hub.to.send(write(self.n, &text)).map_err(|_| "the shared connection is over".into())
    }

    fn read(&self) -> Result<Got, String> {
        match self.rx.try_recv() {
            Ok(t) => Ok(Got::Text(t)),
            Err(mpsc::TryRecvError::Empty) => Ok(Got::Nothing),
            Err(mpsc::TryRecvError::Disconnected) => Err("server closed the connection, or it broke".into()),
        }
    }

    fn close(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        if let Some(end) = self.hub.lines.lock().unwrap().open.get_mut(&self.n) {
            end.closed = Some(Instant::now());
            let _ = self.hub.to.send(self.n.to_string());
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.close();
    }
}

/// The hub's side of a line.
struct End {
    tx: Sender<String>,
    /// Closed by us then; kept until the server says so too, for `Conn::finish`.
    closed: Option<Instant>,
}

#[derive(Default)]
struct Lines {
    open: HashMap<u32, End>,
    next: u32,
    /// The connection ended: no line joins it any more.
    over: bool,
}

/// A shared connection. Its thread alone touches the socket.
struct Hub {
    /// Frames for the server.
    to: Sender<String>,
    lines: Mutex<Lines>,
    rtt_ms: AtomicU64,
    /// Tests: the connection is to break (`Conn::cut`).
    cut: AtomicBool,
}

impl Hub {
    /// A new line for a room that waits on `bell`, with its first message on the way (line 0's
    /// went before); None: there is no room for one here.
    fn line(self: &Arc<Self>, first: &str, bell: &Bell) -> Option<Line> {
        let mut lines = self.lines.lock().unwrap();
        if lines.over || lines.open.len() >= MAX_LINES {
            return None;
        }
        let n = lines.next;
        lines.next += 1;
        let (tx, rx) = channel(bell);
        lines.open.insert(n, End { tx, closed: None });
        // Under the lock: the server takes the numbers only as they go up.
        if n > 0 {
            let _ = self.to.send(write(n, first));
        }
        Some(Line { hub: self.clone(), n, rx, closed: false })
    }

    /// Moves frames both ways until the connection breaks or its last line is closed.
    fn run(&self, mut ws: Ws, mut watch: Option<Watch>, from: mpsc::Receiver<String>, bell: &Bell) {
        let mut pulse = Pulse::new();
        let mut beat = Instant::now() - Duration::from_secs(1);
        let (mut second, mut sent) = (Instant::now(), 0);
        let why = loop {
            if pulse.silent() {
                cut(&mut ws);
                break format!("nothing from the server for {} s", SILENT_FOR.as_secs());
            }
            if self.cut.load(Ordering::SeqCst) {
                cut(&mut ws);
                break "cut by a test".into();
            }
            if beat.elapsed() >= Duration::from_secs(1) {
                beat = Instant::now();
                pulse.beat();
                if let Err(e) = queued(ws.send(Message::Ping(Vec::new().into()))) {
                    break format!("send failed: {e}");
                }
                self.lines.lock().unwrap().open.retain(|_, l| l.closed.is_none_or(|t| t.elapsed() < FORGET_AFTER));
            }
            if second.elapsed() >= Duration::from_secs(1) {
                (second, sent) = (Instant::now(), 0);
            }
            // The rest waits for the next second.
            let now = from.try_iter().take(PER_SECOND - sent).inspect(|_| sent += 1);
            if let Some(e) = { now }.find_map(|t| queued(ws.send(Message::Text(t.into()))).err()) {
                break format!("send failed: {e}");
            }
            {
                let mut lines = self.lines.lock().unwrap();
                if lines.open.is_empty() {
                    lines.over = true;
                    drop(lines);
                    let _ = ws.close(None);
                    drop(watch);
                    return finish(&mut ws);
                }
            }
            let got = take(&mut ws, &mut watch, &mut pulse);
            self.rtt_ms.store(pulse.rtt_ms, Ordering::Relaxed);
            match got {
                Ok(Got::Text(t)) => self.deliver(&t),
                Ok(Got::Other) => {}
                // (With no `watch` the read has waited.)
                Ok(Got::Nothing) if watch.is_none() => {}
                Ok(Got::Nothing) => {
                    let mut until = pulse.silent_at().min(beat + Duration::from_secs(1));
                    if sent == PER_SECOND {
                        until = until.min(second + Duration::from_secs(1));
                    }
                    bell.wait(watch.as_ref(), until);
                }
                Err(e) => break e,
            }
        };
        let mut lines = self.lines.lock().unwrap();
        lines.over = true;
        eprintln!("signaling: the connection of {} rooms ended: {why}", lines.open.len());
        // Each room hears of it by that.
        lines.open.clear();
    }

    fn deliver(&self, frame: &str) {
        let Some((n, message)) = read(frame) else { return };
        let mut lines = self.lines.lock().unwrap();
        match message {
            Some(m) => {
                if let Some(l) = lines.open.get(&n) {
                    let _ = l.tx.send(m.into());
                }
            }
            None => drop(lines.open.remove(&n)),
        }
    }
}

/// What is known of a server.
enum Known {
    /// Someone is opening the first connection to it.
    Opening(Arc<Attempt>),
    Shared(Arc<Hub>),
    /// It knew no lines then.
    Alone(Instant),
}

static SERVERS: Mutex<Option<HashMap<String, Known>>> = Mutex::new(None);

/// The opening of a connection others wait for; Err: why there is none.
#[derive(Default)]
struct Attempt {
    result: Mutex<Option<Result<(), String>>>,
    done: Condvar,
}

/// Tells how an attempt ended, also when it ends in a panic.
struct Opening<'a> {
    url: &'a str,
    attempt: Arc<Attempt>,
    result: Result<Known, String>,
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let result = std::mem::replace(&mut self.result, Err(String::new()));
        let told = result.as_ref().map(|_| ()).map_err(String::clone);
        if let Some(all) = SERVERS.lock().unwrap().as_mut() {
            match result {
                Ok(known) => drop(all.insert(self.url.into(), known)),
                Err(_) => drop(all.remove(self.url)),
            }
        }
        *self.attempt.result.lock().unwrap() = Some(told);
        self.attempt.done.notify_all();
    }
}

/// What to do for one more room on a server.
enum Way {
    Joined(Line),
    Alone,
    Wait(Arc<Attempt>),
    Open(Arc<Attempt>),
}

fn way(url: &str, first: &str, bell: &Bell) -> Way {
    let mut all = SERVERS.lock().unwrap();
    let all = all.get_or_insert_default();
    match all.get(url) {
        Some(Known::Opening(a)) => return Way::Wait(a.clone()),
        Some(Known::Alone(since)) if since.elapsed() < ASK_AGAIN => return Way::Alone,
        Some(Known::Shared(hub)) => {
            if let Some(line) = hub.line(first, bell) {
                return Way::Joined(line);
            }
        }
        _ => {}
    }
    let attempt = Arc::<Attempt>::default();
    all.insert(url.into(), Known::Opening(attempt.clone()));
    Way::Open(attempt)
}

/// A connection to the server at `url` for one room, whose first message (its Join) is `first`.
/// What comes on it later rings `bell`, or ends a `Conn::wait` on it.
pub(crate) fn dial(url: &str, first: &str, bell: &Bell) -> Result<Conn, String> {
    loop {
        match way(url, first, bell) {
            Way::Joined(line) => return Ok(Conn::Line(line)),
            Way::Alone => return Ok(Conn::Own(Own { watch: None, ws: ask(url, first)?, first: None, pulse: Pulse::new() })),
            Way::Open(attempt) => {
                let mut opening = Opening { url, attempt, result: Err("the connection was not made".into()) };
                let made = begin(url, first, bell);
                return match made {
                    Ok((conn, known)) => {
                        opening.result = Ok(known);
                        Ok(conn)
                    }
                    Err(e) => {
                        opening.result = Err(e.clone());
                        Err(e)
                    }
                };
            }
            Way::Wait(attempt) => {
                let mut result = attempt.result.lock().unwrap();
                while result.is_none() {
                    result = attempt.done.wait(result).unwrap();
                }
                // Several rooms do not wait out the same dead server one after another.
                if let Some(Err(e)) = &*result {
                    return Err(e.clone());
                }
            }
        }
    }
}

/// Connects to `url` and sends `first`. Reads still wait (`HANDSHAKE_TIMEOUT`).
fn ask(url: &str, first: &str) -> Result<Ws, String> {
    let mut ws = open(url).map_err(|e| format!("cannot reach server {url}: {e}"))?;
    if let Some(s) = tcp(ws.get_mut()) {
        s.set_nodelay(true).ok();
        // Bounded, so a stalled reconnect cannot hang the thread.
        s.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok();
    }
    ws.send(Message::Text(first.to_string().into())).map_err(|e| e.to_string())?;
    Ok(ws)
}

/// The first connection to a server: what it says first tells whether it knows lines.
fn begin(url: &str, first: &str, bell: &Bell) -> Result<(Conn, Known), String> {
    // Tests only: STREAMER_DEBUG_SIGNALING_ONE_ROOM: a connection for each room, as before.
    let many = std::env::var_os("STREAMER_DEBUG_SIGNALING_ONE_ROOM").is_none();
    let asking = if many { format!("{url}{}{ASK}", if url.contains('?') { '&' } else { '?' }) } else { url.to_string() };
    let mut ws = ask(&asking, first)?;
    let until = Instant::now() + HANDSHAKE_TIMEOUT;
    let said = loop {
        if Instant::now() > until {
            return Err(format!("no welcome from {url}"));
        }
        match ws.read().map_err(|e| e.to_string())? {
            Message::Text(t) => break t.to_string(),
            Message::Close(f) => return Err(format!("server closed the connection: {f:?}")),
            _ => {}
        }
    };
    if said != HELLO {
        return Ok((Conn::Own(Own { watch: None, ws, first: Some(said), pulse: Pulse::new() }), Known::Alone(Instant::now())));
    }
    let watch = no_waiting(&mut ws)?;
    let ours = Bell::new();
    let (to, from) = channel(&ours);
    let hub = Arc::new(Hub { to, lines: Mutex::default(), rtt_ms: AtomicU64::new(0), cut: AtomicBool::new(false) });
    let line = hub.line(first, bell).ok_or("no line on a new connection")?;
    let h = hub.clone();
    std::thread::Builder::new().name("signaling lines".into()).spawn(move || h.run(ws, watch, from, &ours)).map_err(|e| e.to_string())?;
    Ok((Conn::Line(line), Known::Shared(hub)))
}

#[cfg(test)]
mod tests {
    use crate::server_client::ServerClient;
    use protocol::{ClientMsg, PeerId, ServerMsg};
    use std::io::{Read, Write};
    use std::net::{Shutdown, SocketAddr as TcpAddr, TcpListener, TcpStream};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A signaling server behind a proxy that counts the connections to it and can cut them.
    struct Proxied {
        url: String,
        socks: Arc<Mutex<Vec<TcpStream>>>,
    }

    impl Proxied {
        /// `old`: a server that knows no lines (it never sees that it was asked for them).
        fn new(old: bool) -> Self {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                tokio::runtime::Runtime::new().unwrap().block_on(async {
                    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    tx.send(l.local_addr().unwrap()).unwrap();
                    server::serve(l, server::Server::new(server::Config::default())).await.unwrap();
                })
            });
            let to = rx.recv().unwrap();
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("ws://{}/ws", l.local_addr().unwrap());
            let socks: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
            let all = socks.clone();
            std::thread::spawn(move || {
                for a in l.incoming().map(Result::unwrap) {
                    let b = TcpStream::connect(to).unwrap();
                    all.lock().unwrap().push(a.try_clone().unwrap());
                    for (mut from, mut to, up) in [(a.try_clone().unwrap(), b.try_clone().unwrap(), true), (b, a, false)] {
                        std::thread::spawn(move || {
                            let (mut buf, mut head) = ([0u8; 16384], up && old);
                            while let Ok(n @ 1..) = from.read(&mut buf) {
                                let mut data = buf[..n].to_vec();
                                if std::mem::take(&mut head) {
                                    data = String::from_utf8(data).unwrap().replace("many=1", "none=1").into_bytes();
                                }
                                if to.write_all(&data).is_err() {
                                    break;
                                }
                            }
                            let _ = to.shutdown(Shutdown::Both);
                            let _ = from.shutdown(Shutdown::Both);
                        });
                    }
                }
            });
            Self { url, socks }
        }

        /// Connections made so far.
        fn made(&self) -> usize {
            self.socks.lock().unwrap().len()
        }

        fn cut(&self) {
            for s in self.socks.lock().unwrap().iter() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }

        fn join(&self, room: &str, name: &str) -> Member {
            Member::of(ServerClient::join(&self.url, room, name).unwrap())
        }

        /// One member in each room, all joining at once as the app's start does.
        fn join_all(&self, rooms: usize) -> Vec<Member> {
            std::thread::scope(|s| {
                let all: Vec<_> = (0..rooms).map(|i| s.spawn(move || self.join(&format!("room {i}"), "Ann"))).collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            })
        }
    }

    struct Member {
        client: Arc<ServerClient>,
        rx: mpsc::Receiver<ServerMsg>,
    }

    impl Member {
        fn of((client, rx): (Arc<ServerClient>, mpsc::Receiver<ServerMsg>)) -> Self {
            Self { client, rx }
        }

        /// The next message `f` takes; all others are dropped.
        fn until<T>(&self, what: &str, f: impl Fn(ServerMsg) -> Option<T>) -> T {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let m = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|e| panic!("no {what}: {e}"));
                if let Some(t) = f(m) {
                    return t;
                }
            }
        }

        fn say(&self, to: PeerId, text: &str) {
            self.client.send(ClientMsg::Signal { to, kind: "t".into(), payload: text.into() });
        }

        fn hears(&self, from: PeerId, text: &str) {
            self.until(text, |m| matches!(m, ServerMsg::Signal { from: f, payload, .. } if f == from && payload == text).then_some(()));
        }
    }

    /// The same server by another address: who joins there is not on our connection.
    fn elsewhere(url: &str) -> String {
        format!("{url}?else")
    }

    /// Someone else in each room talks with us both ways.
    fn all_talk(url: &str, ours: &[Member]) {
        for (i, us) in ours.iter().enumerate() {
            let them = Member::of(ServerClient::join(&elsewhere(url), &format!("room {i}"), "Bob").unwrap());
            us.say(them.client.id, &format!("to Bob {i}"));
            them.hears(us.client.id, &format!("to Bob {i}"));
            them.say(us.client.id, &format!("to Ann {i}"));
            us.hears(them.client.id, &format!("to Ann {i}"));
        }
    }

    #[test]
    fn rooms_joined_at_once_share_one_connection() {
        let p = Proxied::new(false);
        let ours = p.join_all(6);
        assert_eq!(p.made(), 1);
        all_talk(&p.url, &ours);
        // The connection's round trip is every room's.
        let end = Instant::now() + Duration::from_secs(20);
        while !ours.iter().all(|m| m.client.rtt_ms.load(std::sync::atomic::Ordering::Relaxed) > 0) {
            assert!(Instant::now() < end, "no round trip");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Up to 0.6.1 each of these threads woke about 1000 times a second.
    #[test]
    fn rooms_where_nothing_happens_let_the_processor_sleep() {
        for old in [false, true] {
            let p = Proxied::new(old);
            let ours = p.join_all(4);
            std::thread::sleep(Duration::from_secs(1));
            let mut bells: Vec<_> = ours.iter().map(|m| m.client.bell().clone()).collect();
            if let Some(super::Known::Shared(hub)) = super::SERVERS.lock().unwrap().as_ref().unwrap().get(&p.url) {
                bells.push(hub.to.bell().clone());
            }
            assert_eq!(bells.len(), if old { 4 } else { 5 });
            let before: Vec<_> = bells.iter().map(|b| b.waits()).collect();
            std::thread::sleep(Duration::from_secs(4));
            let waits: Vec<_> = bells.iter().zip(before).map(|(b, n)| b.waits() - n).collect();
            // Once a second for the Alive, and for the few words that come of it.
            assert!(waits.iter().all(|n| (2..=60).contains(n)), "in 4 s: {waits:?}");
        }
    }

    /// A wake that got lost would show as a second here: the next Alive makes up for it.
    #[test]
    fn a_message_wakes_whom_it_is_for() {
        for old in [false, true] {
            let p = Proxied::new(old);
            let ann = p.join("room", "Ann");
            let bob = Member::of(ServerClient::join(&elsewhere(&p.url), "room", "Bob").unwrap());
            let t = Instant::now();
            for i in 0..100 {
                ann.say(bob.client.id, &format!("ping {i}"));
                bob.hears(ann.client.id, &format!("ping {i}"));
                bob.say(ann.client.id, &format!("pong {i}"));
                ann.hears(bob.client.id, &format!("pong {i}"));
            }
            eprintln!("100 there and back: {:?}", t.elapsed());
            assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
        }
    }

    #[test]
    fn a_server_that_knows_no_lines_gets_a_connection_for_each_room() {
        let p = Proxied::new(true);
        let ours = p.join_all(4);
        assert_eq!(p.made(), 4);
        all_talk(&p.url, &ours);
    }

    #[test]
    fn after_a_break_every_room_is_back_over_one_connection() {
        let p = Proxied::new(false);
        let ours = p.join_all(5);
        let bob = Member::of(ServerClient::join(&elsewhere(&p.url), "room 0", "Bob").unwrap());
        let before = p.made();
        p.cut();
        for m in &ours {
            m.until("welcome back", |s| matches!(s, ServerMsg::Welcome { id, .. } if id == m.client.id).then_some(()));
        }
        bob.until("welcome back", |s| matches!(s, ServerMsg::Welcome { .. }).then_some(()));
        assert_eq!(p.made() - before, 2, "one for us and one for Bob");
        // He was not told that we went and came.
        ours[0].say(bob.client.id, "still me");
        bob.until("still me", |m| match m {
            ServerMsg::Signal { payload, .. } => Some(assert_eq!(payload, "still me")),
            ServerMsg::PeerLeft { .. } | ServerMsg::PeerJoined { .. } => panic!("Bob was told of the break"),
            _ => None,
        });
    }

    /// A server at an address of its own; it dies when dropped.
    struct Mortal(TcpAddr, Option<tokio::runtime::Runtime>);

    const SECRET: &[u8] = b"test-secret-only-for-these-tests";

    impl Mortal {
        fn at(addr: &str) -> Self {
            Self::of(addr, server::Server::with_temp(server::Config::default(), server::TempKey::new(SECRET)))
        }

        fn of(addr: &str, server: Arc<server::Server>) -> Self {
            let rt = tokio::runtime::Runtime::new().unwrap();
            let end = Instant::now() + Duration::from_secs(10);
            // The port of one that just died may not be free at once.
            let l = loop {
                match rt.block_on(tokio::net::TcpListener::bind(addr)) {
                    Ok(l) => break l,
                    Err(e) => assert!(Instant::now() < end, "{e}"),
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            let at = l.local_addr().unwrap();
            rt.spawn(server::serve(l, server));
            Self(at, Some(rt))
        }
    }

    impl Drop for Mortal {
        fn drop(&mut self) {
            self.1.take().unwrap().shutdown_background();
        }
    }

    /// Down for longer than the 15 s after which every room was given up before.
    #[test]
    fn a_server_that_died_is_waited_for() {
        let first = Mortal::at("127.0.0.1:0");
        let at = first.0.to_string();
        let url = format!("ws://{at}/ws");
        let [ann, bob, eve] = ["Ann", "Bob", "Eve"].map(|n| Member::of(ServerClient::join(&url, "room", n).unwrap()));
        ann.client.send(ClientMsg::SetStreaming { streaming: true });
        bob.until("stream", |m| matches!(m, ServerMsg::PeerUpdated { peer } if peer.streaming).then_some(()));
        bob.client.send(ClientMsg::Subscribe { streamer: ann.client.id, quality: None });
        ann.until("viewer", |m| matches!(m, ServerMsg::SubscribeRequest { .. }).then_some(()));
        drop(first);
        std::thread::sleep(Duration::from_secs(1));
        ann.say(bob.client.id, "old news");
        std::thread::sleep(Duration::from_secs(22));
        // Left long after the break: nobody is told, and it does not come back for that.
        eve.client.leave_and_wait(Duration::from_secs(2));
        let end = Instant::now() + Duration::from_secs(20);
        while eve.rx.recv_timeout(Duration::from_millis(50)) != Err(mpsc::RecvTimeoutError::Disconnected) {
            assert!(Instant::now() < end, "it goes on trying");
        }
        for m in [&ann, &bob] {
            assert!(m.client.reconnecting.load(std::sync::atomic::Ordering::SeqCst));
        }
        ann.client.send(ClientMsg::SetStreaming { streaming: false });
        let _second = Mortal::at(&at);
        let back = |m: &Member| {
            m.until("same place", |s| match s {
                ServerMsg::Welcome { id, restored, peers, .. } => {
                    assert_eq!((id, restored), (m.client.id, true));
                    Some(peers)
                }
                _ => None,
            })
        };
        back(&ann);
        // What was asked for while it was away is done now, and an old word is not said.
        let end = Instant::now() + Duration::from_secs(8);
        let mut stopped = back(&bob).iter().any(|p| p.id == ann.client.id && !p.streaming);
        if stopped {
            ann.say(bob.client.id, "last");
        }
        while let Ok(m) = bob.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            match m {
                ServerMsg::PeerJoined { peer } | ServerMsg::PeerUpdated { peer } => stopped = !peer.streaming,
                ServerMsg::Signal { payload, .. } if payload == "last" => break,
                ServerMsg::Signal { payload, .. } => panic!("told {payload}"),
                _ => {}
            }
            if stopped {
                ann.say(bob.client.id, "last");
            }
        }
        assert!(stopped, "her stream still shows");
    }

    /// A server that is there and takes nobody, for longer than 15 s: who talks with someone goes on.
    #[test]
    fn a_refusal_ends_no_talk() {
        let first = Mortal::at("127.0.0.1:0");
        let at = first.0.to_string();
        let [ann, bob] = ["Ann", "Bob"].map(|n| Member::of(ServerClient::join(&format!("ws://{at}/ws"), "room", n).unwrap()));
        ann.client.go_on_while(|| true);
        drop(first);
        let full = server::Config { max_room_size: 0, ..server::Config::default() };
        let second = Mortal::of(&at, server::Server::with_temp(full, server::TempKey::new(SECRET)));
        let end = Instant::now() + Duration::from_secs(25);
        while bob.rx.recv_timeout(Duration::from_millis(50)) != Err(mpsc::RecvTimeoutError::Disconnected) {
            assert!(Instant::now() < end, "with nobody to talk to, it goes on trying");
        }
        drop(second);
        let _third = Mortal::at(&at);
        ann.until("same place", |m| matches!(m, ServerMsg::Welcome { id, .. } if id == ann.client.id).then_some(()));
    }

    /// Two who watch and talk, with no server for longer than 15 s: the link between them is the
    /// same one all the while, and the server that comes back is told who watches.
    #[test]
    fn a_pair_goes_on_with_no_server() {
        use crate::{chat::LinkState, config, session::Session};
        gst::init().unwrap();
        let first = Mortal::at("127.0.0.1:0");
        let at = first.0.to_string();
        // Ann's: every request for her stream is seen on its way.
        let (asked, seen) = mpsc::channel();
        let [ann, bob] = ["Ann", "Bob"].map(|name| {
            let (client, from) = ServerClient::join(&format!("ws://{at}/ws"), "room", name).unwrap();
            let ((to, rx), asked) = (mpsc::channel(), asked.clone());
            std::thread::spawn(move || {
                for m in from {
                    match &m {
                        ServerMsg::SubscribeRequest { quality, .. } => drop(asked.send(quality.clone())),
                        ServerMsg::Signal { kind, payload, .. } if kind == "v/quality" => drop(asked.send(Some(format!("now {payload}")))),
                        _ => {}
                    }
                    let _ = to.send(m);
                }
            });
            let s = Session::run(client, rx, "room", name, false).unwrap().0;
            s.start_chat(config::IceConfig { stun: None, ..Default::default() }).unwrap();
            s
        });
        let up = || [(&ann, bob.id), (&bob, ann.id)].iter().all(|(s, other)| s.chat().unwrap().states().contains(&(*other, LinkState::Open)));
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(30);
            while !f() {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        until("no link", &up);
        ann.client.send(ClientMsg::SetStreaming { streaming: true });
        until("no stream", &|| bob.peers().iter().any(|p| p.id == ann.id && p.streaming));
        let cfg = config::ViewerConfig { headless: true, audio: false, ..Default::default() };
        bob.watch(ann.id, cfg, Some("720p30 2000".into())).unwrap();
        assert_eq!(seen.recv_timeout(Duration::from_secs(5)).unwrap().as_deref(), Some("720p30 2000"));
        let link = || Arc::as_ptr(&bob.chat().unwrap().peer(ann.id).unwrap()) as usize;
        let before = link();
        drop(first);
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            assert!(up(), "the link went with the server");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ann.reconnecting() && bob.reconnecting());
        bob.set_watch_quality(ann.id, "720p30 4000");
        // That word gets old and is dropped.
        std::thread::sleep(Duration::from_secs(22));
        let _second = Mortal::at(&at);
        for said in ["720p30 4000", "now 720p30 4000"] {
            assert_eq!(seen.recv_timeout(Duration::from_secs(20)).unwrap().as_deref(), Some(said));
        }
        until("not back", &|| !ann.reconnecting() && !bob.reconnecting());
        std::thread::sleep(Duration::from_secs(1));
        assert!(up() && link() == before, "the link was made anew");
        assert!(bob.watching().iter().any(|w| w.streamer == ann.id), "the watch ended");
        ann.leave();
        bob.leave();
    }

    /// It ran on, and let us go: no waiting then, and nobody sees someone new come and go.
    #[test]
    fn a_place_let_go_ends_it_at_once() {
        let first = Mortal::at("127.0.0.1:0");
        let at = first.0.to_string();
        let ann = Member::of(ServerClient::join(&format!("ws://{at}/ws"), "room", "Ann").unwrap());
        drop(first);
        // Bob is there by another address before Ann can come.
        let long_ago = server::Config { restore_for: Duration::ZERO, ..server::Config::default() };
        let again = server::Server::with_temp(long_ago, server::TempKey::new(SECRET));
        let theirs = Mortal::of("127.0.0.1:0", again.clone());
        let bob = Member::of(ServerClient::join(&format!("ws://{}/ws", theirs.0), "room", "Bob").unwrap());
        let _ours = Mortal::of(&at, again);
        let end = Instant::now() + Duration::from_secs(10);
        while ann.rx.recv_timeout(Duration::from_millis(50)) != Err(mpsc::RecvTimeoutError::Disconnected) {
            assert!(Instant::now() < end, "it goes on trying");
        }
        assert_eq!(bob.rx.recv_timeout(Duration::from_millis(300)), Err(mpsc::RecvTimeoutError::Timeout));
    }

    #[test]
    fn a_room_is_left_and_the_others_stay() {
        let p = Proxied::new(false);
        let mut ours = p.join_all(3);
        let bob = Member::of(ServerClient::join(&elsewhere(&p.url), "room 0", "Bob").unwrap());
        let gone = ours.remove(0);
        gone.client.leave_and_wait(Duration::from_secs(5));
        bob.until("leave", |m| matches!(m, ServerMsg::PeerLeft { id } if id == gone.client.id).then_some(()));
        ours[0].say(ours[0].client.id, "to myself");
        ours[0].hears(ours[0].client.id, "to myself");
        // A room closed with its place kept: nobody is told, and we take it back.
        let resume = ours[1].client.resume.clone();
        ours[1].client.close_keeping_place();
        std::thread::sleep(Duration::from_millis(300));
        let (back, _rx) = ServerClient::join_resuming(&p.url, "room 2", "Ann", None, resume, false).unwrap();
        assert!(back.resumed);
        assert_eq!(p.made(), 2, "ours and Bob's");
    }

    #[test]
    fn a_refused_room_says_why_and_leaves_the_others_alone() {
        let p = Proxied::new(false);
        let ours = p.join_all(2);
        let e = ServerClient::join(&p.url, "room 0", "").err().unwrap();
        assert_eq!(e, "server refused join: room or name is empty or too long");
        all_talk(&p.url, &ours);
    }

    #[test]
    fn more_rooms_than_lines_take_a_second_connection() {
        let p = Proxied::new(false);
        let ours = p.join_all(protocol::many::MAX_LINES + 2);
        assert_eq!(p.made(), 2);
        all_talk(&p.url, &ours);
    }

    /// Each room keeps to its own limit, and all of them together would not.
    #[test]
    fn many_rooms_busy_at_once_are_not_cut_off() {
        let p = Proxied::new(false);
        let ours = p.join_all(5);
        for m in &ours {
            (0..400).for_each(|_| m.say(m.client.id, "x"));
            m.say(m.client.id, "last");
        }
        for m in &ours {
            m.hears(m.client.id, "last");
        }
        assert_eq!(p.made(), 1);
    }

    #[test]
    fn a_dead_server_fails_all_at_once() {
        // Takes the connection and says nothing.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/ws", l.local_addr().unwrap());
        let t = Instant::now();
        std::thread::scope(|s| {
            for i in 0..4 {
                let url = &url;
                s.spawn(move || assert!(ServerClient::join(url, &format!("room {i}"), "Ann").is_err()));
            }
        });
        assert!(t.elapsed() < Duration::from_secs(25), "{:?}: one waited after another", t.elapsed());
    }

    /// Probe: a connection over TLS for PROBE_SECS, with traffic and silence by turns, never breaks.
    fn long_tls(old: bool) {
        use std::io::BufRead;
        let secs: u64 = std::env::var("PROBE_SECS").unwrap().parse().unwrap();
        let p = Proxied::new(old);
        let port = p.url.split(':').nth(2).unwrap().split('/').next().unwrap().to_string();
        let mut c = std::process::Command::new("python").args([&std::env::var("PROBE_PROXY").unwrap(), &port, &std::env::var("PROBE_CERT").unwrap(), &std::env::var("PROBE_KEY").unwrap()]).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut l = String::new();
        std::io::BufReader::new(c.stdout.take().unwrap()).read_line(&mut l).unwrap();
        let url = format!("wss://localhost:{}/ws", l.trim());
        let ours: Vec<_> = (0..5).map(|i| Member::of(ServerClient::join(&url, &format!("r{i}"), "Ann").unwrap())).collect();
        let theirs: Vec<_> = (0..5).map(|i| Member::of(ServerClient::join(&elsewhere(&url), &format!("r{i}"), "Bob").unwrap())).collect();
        let made = p.made();
        let (begun, mut n, mut worst, mut x) = (Instant::now(), 0u64, Duration::ZERO, 12345u64);
        while begun.elapsed() < Duration::from_secs(secs) {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let r = (x >> 33) as usize;
            let (a, b) = (&ours[r % 5], &theirs[r % 5]);
            let text = format!("{n} {}", "x".repeat(r / 5 % 9000));
            let t = Instant::now();
            a.say(b.client.id, &text);
            b.hears(a.client.id, &text);
            b.say(a.client.id, &text);
            a.hears(b.client.id, &text);
            worst = worst.max(t.elapsed());
            n += 1;
            assert_eq!(p.made(), made, "a connection was made anew after {:?}", begun.elapsed());
            // Now and then nothing for seconds, else close together.
            std::thread::sleep(Duration::from_millis(if n % 500 == 0 { 8000 } else { (r / 7 % 60) as u64 }));
        }
        let waits: Vec<_> = ours.iter().map(|m| m.client.bell().waits() as u64 / secs).collect();
        println!("PROBE old={old}: {n} there and back in {secs} s, worst {worst:?}, connections {made}, waits/s {waits:?}");
        let _ = c.kill();
    }

    #[test]
    fn long_tls_shared() {
        long_tls(false);
    }

    #[test]
    fn long_tls_own() {
        long_tls(true);
    }
}
