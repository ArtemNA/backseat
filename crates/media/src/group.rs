//! Finds a room on servers that work as one (`protocol::ServerMsg::Moved`): goes where they send us,
//! and asks the others when the one we know does not answer.
//!
//! A server sends us to another only with the user's word for it, once for each server that does so
//! (`trust`), or it could lead people anywhere: until then the room is not entered, and the error
//! names the other server and the one that sends us (`another`), for `agree`. The addresses of a group outlive a start of the app (`keep`): the server in an
//! invite may be the one that is down.

use crate::lines::Conn;
use crate::platform::wait::Bell;
use crate::server_client::{connect, No, Welcomed};
use protocol::ClientMsg;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// In the error of a join that waits for the user's word (`agree`); the hosts follow (`another`).
const ANOTHER: &str = "the room is on another server: ";
const SAYS: &str = ", says ";

/// Servers asked at most in one search, and of these with no answer: each may take seconds.
const HOPS: usize = 8;
const SILENT: usize = 4;
/// Addresses kept for one server.
const KEPT: usize = 32;

/// What is known of groups, for the app to keep.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Known {
    /// Servers that may send us to others, by host.
    pub trusted: BTreeSet<String>,
    /// To the address a room is saved with, the others of its group.
    pub others: BTreeMap<String, Vec<String>>,
}

type Keep = Box<dyn Fn(&Known) + Send + Sync>;

struct State {
    known: Known,
    keep: Option<Keep>,
}

static STATE: Mutex<State> = Mutex::new(State { known: Known { trusted: BTreeSet::new(), others: BTreeMap::new() }, keep: None });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `wss://host:port/ws` as its host and port.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// What an earlier start knew, and where changes go.
pub fn keep(known: Known, keep: impl Fn(&Known) + Send + Sync + 'static) {
    let mut s = state();
    s.known = known;
    s.keep = Some(Box::new(keep));
}

fn change(f: impl FnOnce(&mut Known)) {
    let mut s = state();
    let was = s.known.clone();
    f(&mut s.known);
    if s.known != was {
        if let Some(k) = &s.keep {
            k(&s.known);
        }
    }
}

/// The server at `url` may send us to others from now on, and these further.
pub fn trust(url: &str) {
    change(|k| {
        k.trusted.insert(host(url).into());
    });
}

/// A room is on another server, or may be, and the user has not agreed to go there.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Another {
    /// The hosts: where to, and who says so.
    pub to: String,
    pub from: String,
    /// `from` does not answer, and `to` is one that it named before; else it sends us there.
    pub silent: bool,
}

impl Another {
    /// The user goes: from now on `from` may send us on.
    pub fn agree(&self) {
        trust(&self.from);
    }
}

/// What a join's error says of another server.
pub fn another(error: &str) -> Option<Another> {
    let (why, hosts) = error.split_once(ANOTHER)?;
    let (to, from) = hosts.split_once(SAYS)?;
    Some(Another { to: to.into(), from: from.into(), silent: !why.is_empty() })
}

fn asks(why: &str, from: &str, to: &str) -> No {
    No::Asks(format!("{why}{ANOTHER}{}{SAYS}{}", host(to), host(from)))
}

/// Whether the server's name leads to an address.
fn named(url: &str) -> bool {
    let at = host(url);
    let at = if at.rsplit(':').next().is_some_and(|p| p.parse::<u16>().is_ok()) { at.to_string() } else { format!("{at}:443") };
    std::net::ToSocketAddrs::to_socket_addrs(&at).is_ok_and(|mut a| a.next().is_some())
}

/// Never from an encrypted connection to an open one.
fn safe(from: &str, to: &str) -> bool {
    to.starts_with("wss://") || to.starts_with("ws://") && !from.starts_with("wss://")
}

fn may(from: &str, to: &str) -> bool {
    if !safe(from, to) {
        return false;
    }
    if host(from) == host(to) {
        return true;
    }
    if state().known.trusted.contains(host(from)) {
        change(|k| {
            k.trusted.insert(host(to).into());
        });
        return true;
    }
    false
}

fn trusted(url: &str) -> bool {
    state().known.trusted.contains(host(url))
}

/// Where a room was last, and where else it may be.
#[derive(Clone, Default)]
pub(crate) struct Way {
    /// The address the room is saved with.
    entry: String,
    /// The server it is on.
    pub now: String,
    others: Vec<String>,
    /// A room the apps make for themselves (`protocol::service`): only who has its secret code is
    /// there, and its server is chosen by that code, so it is gone to with no question.
    free: bool,
}

impl Way {
    pub fn new(entry: &str) -> Self {
        Self { entry: entry.into(), now: entry.into(), ..Self::default() }
    }

    pub fn free(self, free: bool) -> Self {
        Self { free, ..self }
    }

    fn may(&self, from: &str, to: &str) -> bool {
        if self.free {
            return safe(from, to);
        }
        // Named by one that may send us on: it may as well.
        if (trusted(&self.now) || trusted(&self.entry)) && self.all().iter().any(|u| u == from) {
            trust(from);
        }
        may(from, to)
    }

    fn arrived(&mut self, at: String, others: &[String]) {
        self.others = others.to_vec();
        // Named by one that may send us on: it may as well.
        if trusted(&self.now) || trusted(&self.entry) {
            change(|k| {
                k.trusted.insert(host(&at).into());
            });
        }
        if !others.is_empty() && !self.free {
            // (The entry too: the next start may find it down.)
            change(|k| {
                let known = k.others.entry(self.entry.clone()).or_default();
                for o in others.iter().chain([&at]) {
                    if known.len() < KEPT && *o != self.entry && !known.contains(o) {
                        known.push(o.clone());
                    }
                }
            });
        }
        self.now = at;
    }

    /// Everyone who may know where the room is, the likeliest first.
    fn all(&self) -> Vec<String> {
        let kept = state().known.others.get(&self.entry).cloned().unwrap_or_default();
        let mut all = vec![];
        for u in [&self.now].into_iter().chain(&self.others).chain([&self.entry]).chain(&kept) {
            if !all.contains(u) {
                all.push(u.clone());
            }
        }
        all.retain(|u| *u == self.now || safe(&self.now, u));
        all
    }

    /// Whether we may go to `url` without being sent.
    fn known(&self, url: &str) -> bool {
        self.free || url == self.now || url == self.entry || trusted(&self.now) || trusted(&self.entry)
    }

    /// The user's word is asked for, to go from the server that did not answer to another of its group.
    fn ask(&self, silent: &[String], why: &str) -> Option<No> {
        // One whose name is there: it may be gone for good, and with no network here none is.
        let to = self.all().into_iter().find(|u| !silent.contains(u) && !self.known(u) && named(u))?;
        Some(asks(&format!("{why}; "), &self.now, &to))
    }

    /// Joins the room wherever it is now. `bell`: see `lines::dial`.
    pub fn enter(&mut self, join: &ClientMsg, bell: &Bell) -> Result<(Conn, Welcomed), No> {
        let mut join = join.clone();
        let (mut at, mut from) = (self.now.clone(), None::<String>);
        let (mut silent, mut first) = (vec![], None);
        for _ in 0..HOPS {
            if let ClientMsg::Join { tried, .. } = &mut join {
                *tried = Some(silent.clone());
            }
            match connect(&at, &join, bell) {
                Ok((conn, w)) => {
                    self.arrived(at, &w.others);
                    return Ok((conn, w));
                }
                Err(No::Elsewhere(to)) => {
                    if !safe(&at, &to) {
                        return Err(No::Server(format!("cannot reach server: {} is not encrypted", host(&to))));
                    }
                    if !self.may(&at, &to) {
                        return Err(asks("", &at, &to));
                    }
                    if silent.contains(&to) {
                        break;
                    }
                    from = Some(std::mem::replace(&mut at, to));
                }
                Err(No::Server(e)) => {
                    // (That one will know in a moment: more than one that said nothing.)
                    if first.is_none() || e == protocol::temp::STARTING {
                        first = Some(e);
                    }
                    silent.push(at.clone());
                    // The one that sent us here takes the room itself, if most of them do not see this one either.
                    let next = from.take().into_iter().chain(self.all().into_iter().filter(|u| self.known(u))).find(|u| !silent.contains(u));
                    match next.filter(|_| silent.len() < SILENT) {
                        Some(n) => at = n,
                        None => break,
                    }
                }
                Err(e) => return Err(e),
            }
        }
        // With none silent they do not agree where the room is: in a moment they do.
        let why = first.unwrap_or_else(|| protocol::temp::STARTING.into());
        let ask = if why == protocol::temp::STARTING { None } else { self.ask(&silent, &why) };
        Err(ask.unwrap_or(No::Server(why)))
    }

    /// The server sent us to `to`.
    pub fn sent(&mut self, to: &str) -> bool {
        let may = self.may(&self.now, to);
        if may {
            let was = std::mem::replace(&mut self.now, to.into());
            if !self.others.contains(&was) {
                self.others.push(was);
            }
        }
        may
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_client::ServerClient;
    use protocol::{temp, ServerMsg};
    use std::sync::mpsc::Receiver;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const SECRET: &[u8] = b"test-secret-only-for-these-tests";

    /// A server of a group of two; it goes down as this is dropped.
    struct Node(Option<tokio::runtime::Runtime>, Arc<server::Server>);

    impl Drop for Node {
        fn drop(&mut self) {
            self.0.take().unwrap().shutdown_background();
        }
    }

    fn node(n: u8, ports: [u16; 2]) -> Node {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let s = server::Server::with_temp(server::Config::default(), server::TempKey::new(SECRET));
        let timing = server::group::Timing { every: Duration::from_millis(200), within: Duration::from_millis(1000), stable: Duration::from_secs(2) };
        s.set_group(n, &format!("0=http://127.0.0.1:{},1=http://127.0.0.1:{}", ports[0], ports[1]), timing).unwrap();
        let l = rt.block_on(async {
            loop {
                // (The connections of the one before may still hold the port.)
                match tokio::net::TcpListener::bind(("127.0.0.1", ports[n as usize])).await {
                    Ok(l) => return l,
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
        rt.spawn(server::serve(l, s.clone()));
        Node(Some(rt), s)
    }

    fn free() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    fn url(port: u16) -> String {
        format!("ws://127.0.0.1:{port}/ws")
    }

    fn welcomed(rx: &Receiver<ServerMsg>, others: usize) -> Duration {
        let begun = Instant::now();
        let mut there = 0;
        while there < others {
            match rx.recv_timeout(Duration::from_secs(20)).expect("not back") {
                ServerMsg::Welcome { peers, .. } => there = peers.len(),
                ServerMsg::PeerJoined { .. } => there += 1,
                ServerMsg::PeerLeft { .. } => panic!("told that someone left"),
                _ => {}
            }
        }
        begun.elapsed()
    }

    #[test]
    fn a_room_is_found_when_its_server_goes_down_and_followed_back() {
        let ports = [free(), free()];
        let (_first, second) = (node(0, ports), node(1, ports));
        let key = server::TempKey::new(SECRET).unwrap();
        let room = key.make_on(temp::FOREVER, 1);
        let (home, other) = (url(ports[1]), url(ports[0]));
        // Not sent anywhere before the user says so.
        let e = ServerClient::join(&other, &room, "ann").err().expect("sent to a server nobody agreed to");
        let there = another(&e).unwrap();
        assert_eq!(there, Another { to: host(&home).into(), from: host(&other).into(), silent: false });
        there.agree();
        let (ann, a) = ServerClient::join(&other, &room, "ann").unwrap();
        let (bob, b) = ServerClient::join(&home, &room, "bob").unwrap();
        assert_eq!((second.1.peer_count(), ann.peers.len(), bob.peers.len()), (2, 0, 1));

        drop(second);
        println!("together on the other server after {:?} and {:?}", { a.recv().unwrap(); welcomed(&a, 1) }, welcomed(&b, 1));
        assert_eq!(_first.1.peer_count(), 2);
        // Someone new, who knows only the server that is down, from an earlier start.
        let (eve, _e) = ServerClient::join(&home, &room, "eve").unwrap();
        assert_eq!(eve.peers.len(), 2);

        let second = node(1, ports);
        println!("home after {:?} and {:?}", welcomed(&a, 2), welcomed(&b, 2));
        let until = Instant::now() + Duration::from_secs(10);
        while second.1.peer_count() < 3 {
            assert!(Instant::now() < until, "the room did not go home");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Nobody was sent on from there yet, so nobody was asked: a server that dies asks for that.
    #[test]
    fn the_user_is_asked_as_a_server_they_do_not_know_well_goes_down() {
        let ports = [free(), free()];
        let (_first, second) = (node(0, ports), node(1, ports));
        let key = server::TempKey::new(SECRET).unwrap();
        let room = key.make_on(temp::FOREVER, 1);
        let (home, other) = (url(ports[1]), url(ports[0]));
        // Until they know of each other.
        std::thread::sleep(Duration::from_millis(600));
        // The apps' own rooms are found with no question.
        let all: Vec<_> = ["GT7GSGEHZYAA", "GT7GSGEHZYAB", "GT7GSGEHZYAC", "GT7GSGEHZYAD", "GT7GSGEHZYAE", "GT7GSGEHZYAF", "GT7GSGEHZYAG", "GT7GSGEHZYAH"].iter().map(|c| ServerClient::join_service(&home, &format!("devices-{c}"), "pc", vec![]).unwrap()).collect();
        assert!(_first.1.peer_count() > 0 && _first.1.peer_count() < all.len());
        drop(all);
        assert!(!trusted(&home) && !trusted(&other));

        let (ann, a) = ServerClient::join(&home, &room, "ann").unwrap();
        drop(second);
        let until = Instant::now() + Duration::from_secs(20);
        let asked = loop {
            assert!(Instant::now() < until, "nobody asked");
            if let Some(a) = ann.asks() {
                break a;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(asked, Another { to: host(&other).into(), from: host(&home).into(), silent: true });
        // Someone who comes just now is asked too.
        let e = ServerClient::join(&home, &room, "bob").err().unwrap();
        assert_eq!(another(&e), Some(asked.clone()), "{e}");
        asked.agree();
        while !matches!(a.recv_timeout(Duration::from_secs(10)).expect("not back"), ServerMsg::Welcome { id, .. } if id == ann.id) {}
        assert_eq!(ann.asks(), None);
        assert!(ServerClient::join(&home, &room, "bob").unwrap().0.peers.iter().any(|p| p.id == ann.id));
    }

    /// Of three servers the client may ask first the one that sends it on to the third.
    #[test]
    fn a_server_named_by_a_trusted_one_may_send_us_on() {
        let [a, b, c] = ["wss://one.example/ws", "wss://two.example/ws", "wss://three.example/ws"];
        let mut way = Way::new(a);
        way.arrived(a.into(), &[b.into(), c.into()]);
        assert!(!way.may(b, c));
        trust(a);
        assert!(!way.may("wss://stranger.example/ws", c));
        assert!(way.may(b, c));
    }

    #[test]
    fn the_user_is_asked_of_a_server_that_is_there() {
        let (home, gone, there) = ("ws://home.invalid/ws", "ws://gone.invalid/ws", "ws://127.0.0.1:9/ws");
        let mut way = Way::new(home);
        way.others = vec![gone.into()];
        assert!(way.ask(&[home.into()], "x").is_none(), "as with no network");
        way.others.push(there.into());
        let Some(No::Asks(e)) = way.ask(&[home.into()], "x") else { panic!() };
        assert_eq!(another(&e), Some(Another { to: "127.0.0.1:9".into(), from: "home.invalid".into(), silent: true }));
    }

    #[test]
    fn an_encrypted_room_does_not_go_to_an_open_server() {
        trust("wss://a.example/ws");
        assert!(may("wss://a.example/ws", "wss://b.example/ws") && may("wss://b.example/ws", "wss://c.example/ws"));
        assert!(!may("wss://a.example/ws", "ws://d.example/ws") && !may("ws://e.example/ws", "file:///x"));
        assert!(may("wss://x.example/ws", "wss://x.example/ws"));
    }
}
