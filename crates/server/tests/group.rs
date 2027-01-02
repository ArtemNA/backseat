//! Several servers as one group, on localhost, each in a runtime of its own so that it can go down.

use futures_util::{SinkExt, StreamExt};
use protocol::{temp, Back, ClientMsg, PeerId, PeerInfo, Resume, ServerMsg};
use server::group::Timing;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const SECRET: &[u8] = b"test-secret-only-for-these-tests";

fn key() -> server::TempKey {
    server::TempKey::new(SECRET).unwrap()
}

/// A server's address: it stays while servers there come and go. With `cut` the other servers do not
/// get through, though people do.
struct Address {
    port: u16,
    to: Arc<Mutex<Option<u16>>>,
    cut: tokio::sync::watch::Sender<bool>,
    /// Nobody gets through, and the server there runs on.
    off: tokio::sync::watch::Sender<bool>,
    /// What servers ask takes 100 ms longer.
    slow: Arc<AtomicBool>,
}

impl Address {
    async fn new() -> Self {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, to) = (l.local_addr().unwrap().port(), Arc::new(Mutex::new(None)));
        let (cut, is_cut) = tokio::sync::watch::channel(false);
        let (off, is_off) = tokio::sync::watch::channel(false);
        let slow = Arc::new(AtomicBool::new(false));
        let (now, slowly): (Arc<Mutex<Option<u16>>>, _) = (to.clone(), slow.clone());
        tokio::spawn(async move {
            while let Ok((mut from, _)) = l.accept().await {
                let (to, mut cut, mut off, slowly) = (*now.lock().unwrap(), is_cut.clone(), is_off.clone(), slowly.clone());
                tokio::spawn(async move {
                    let mut head = vec![0; 4096];
                    let n = from.read(&mut head).await.unwrap_or(0);
                    let servers = head.starts_with(b"POST ");
                    if servers && *cut.borrow() || *off.borrow() {
                        return;
                    }
                    if servers && slowly.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let Some(to) = to else { return };
                    let Ok(mut s) = TcpStream::connect(("127.0.0.1", to)).await else { return };
                    s.write_all(&head[..n]).await.unwrap();
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut from, &mut s) => {}
                        _ = cut.wait_for(|c| *c && servers) => {}
                        _ = off.wait_for(|o| *o) => {}
                    }
                });
            }
        });
        Self { port, to, cut, off, slow }
    }

    fn ws(&self) -> String {
        format!("ws://127.0.0.1:{}/ws", self.port)
    }
}

struct Node {
    server: Arc<server::Server>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for Node {
    fn drop(&mut self) {
        self.runtime.take().unwrap().shutdown_background();
    }
}

struct Cluster {
    at: Vec<Address>,
    nodes: Vec<Option<Node>>,
    stable: Duration,
    config: server::Config,
    every: Duration,
}

impl Cluster {
    async fn new(n: usize, stable: Duration) -> Self {
        Self::with(n, stable, server::Config::default(), Duration::from_millis(200)).await
    }

    async fn with(n: usize, stable: Duration, config: server::Config, every: Duration) -> Self {
        let mut c = Self { at: vec![], nodes: vec![], stable, config, every };
        for _ in 0..n {
            c.at.push(Address::new().await);
            c.nodes.push(None);
        }
        for i in 0..n {
            c.start(i, n).await;
        }
        for i in 0..n {
            c.ready(i).await;
        }
        c
    }

    /// `known`: how many servers its settings name.
    async fn start(&mut self, i: usize, known: usize) {
        let members = (0..known.max(i + 1)).map(|k| format!("{k}=http://127.0.0.1:{}", self.at[k].port)).collect::<Vec<_>>().join(",");
        let timing = Timing { every: self.every, within: Duration::from_millis(1000), stable: self.stable };
        let server = server::Server::with_rooms(self.config.clone(), Some(key()), Some(HashSet::from(["K7Q29XMB4TQ1".to_string()])));
        server.set_open(server::open::Open::new(None).unwrap());
        server.set_admin(server::admin::Admin::new(PASSWORD, false).unwrap());
        server.set_group(i as u8, &members, timing).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let s = server.clone();
        let port = runtime
            .spawn(async move {
                let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let port = l.local_addr().unwrap().port();
                tokio::spawn(server::serve(l, s));
                port
            })
            .await
            .unwrap();
        *self.at[i].to.lock().unwrap() = Some(port);
        self.nodes[i] = Some(Node { server, runtime: Some(runtime) });
    }

    /// Until it lets people in.
    async fn ready(&self, i: usize) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let (mut ws, said) = say(&self.at[i].ws(), &join("K7Q29XMB4TQ1", "probe", None, Some(vec![]))).await.unwrap();
            let _ = ws.send(Message::Text(ClientMsg::Leave.to_json().into())).await;
            if !matches!(&said, ServerMsg::Error { message } if message == temp::STARTING) {
                return;
            }
            assert!(Instant::now() < until, "server {i} is not ready");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn kill(&mut self, i: usize) {
        *self.at[i].to.lock().unwrap() = None;
        self.nodes[i] = None;
    }

    fn ws(&self, i: usize) -> String {
        self.at[i].ws()
    }

    /// The number of the server at `url`.
    fn at(&self, url: &str) -> usize {
        (0..self.at.len()).find(|i| self.ws(*i) == url).unwrap_or_else(|| panic!("{url} is none of ours"))
    }

    fn room(&self, home: u8) -> String {
        key().make_on(temp::FOREVER, home)
    }

    fn people(&self, i: usize) -> usize {
        self.nodes[i].as_ref().unwrap().server.peer_count()
    }

    async fn admin(&self, i: usize, body: &str) -> String {
        let port = self.at[i].port;
        let ask = move |path: &'static str, body: String, cookie: String| async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            let head = format!("POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nX-Backseat-Admin: 1\r\nCookie: {cookie}\r\nContent-Length: {}\r\n\r\n", body.len());
            s.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
            let mut all = String::new();
            s.read_to_string(&mut all).await.unwrap();
            all
        };
        let got = ask("/admin/login", format!(r#"{{"password":"{PASSWORD}"}}"#), String::new()).await;
        let cookie = got.lines().find_map(|l| l.strip_prefix("set-cookie: ")).expect("no session").split(';').next().unwrap().to_string();
        if body.is_empty() {
            return got;
        }
        ask("/admin/room", body.into(), cookie).await
    }
}

const PASSWORD: &str = "a password only for these tests";

fn join(room: &str, name: &str, resume: Option<Resume>, tried: Option<Vec<String>>) -> ClientMsg {
    let back = resume.is_some().then(Back::default);
    ClientMsg::Join { room: room.into(), name: name.into(), title: Some("Friends".into()), resume, pass: vec![], hidden: Some(false), lock: None, back, tried }
}

async fn next(ws: &mut Ws) -> Option<ServerMsg> {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await.ok()? {
            Some(Ok(Message::Text(t))) => return Some(protocol::parse_server(&t).unwrap()),
            Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
            Some(Ok(_)) => continue,
        }
    }
}

/// None: nobody there.
async fn say(url: &str, m: &ClientMsg) -> Option<(Ws, ServerMsg)> {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.ok()?;
    ws.send(Message::Text(m.to_json().into())).await.ok()?;
    let said = next(&mut ws).await?;
    Some((ws, said))
}

/// Someone in a room, as the apps do it: goes where the servers send them.
struct Person {
    ws: Ws,
    url: String,
    room: String,
    name: String,
    place: Resume,
    peers: Vec<PeerInfo>,
    others: Vec<String>,
    /// All that was said of the others leaving.
    left: Vec<PeerId>,
}

/// Looks for `room` from `first` on, then at `others`: the server where it is, and its Welcome.
async fn find(first: &str, others: &[String], room: &str, name: &str, place: Option<Resume>) -> Result<(Ws, String, ServerMsg), String> {
    let (mut url, mut tried, mut from) = (first.to_string(), Vec::<String>::new(), None::<String>);
    for _ in 0..8 {
        match say(&url, &join(room, name, place.clone(), Some(tried.clone()))).await {
            Some((ws, w @ ServerMsg::Welcome { .. })) => return Ok((ws, url, w)),
            Some((_, ServerMsg::Moved { to })) => from = Some(std::mem::replace(&mut url, to)),
            Some((_, ServerMsg::Error { message })) => return Err(message),
            Some((_, m)) => return Err(format!("{m:?}")),
            None => {
                tried.push(url.clone());
                let next = from.take().into_iter().chain(others.iter().cloned()).find(|u| !tried.contains(u));
                url = next.ok_or("nobody answers")?;
            }
        }
    }
    Err("sent around".into())
}

impl Person {
    async fn come(url: &str, room: &str, name: &str) -> Self {
        Self::of(find(url, &[], room, name, None).await.unwrap(), room, name)
    }

    fn of((ws, url, said): (Ws, String, ServerMsg), room: &str, name: &str) -> Self {
        let ServerMsg::Welcome { id, token, peers, others, .. } = said else { unreachable!() };
        Self { ws, url, room: room.into(), name: name.into(), place: Resume { id, token: token.unwrap() }, peers, others, left: vec![] }
    }

    fn id(&self) -> PeerId {
        self.place.id
    }

    /// Goes on until `done`, coming back whenever the connection ends; how long it took.
    async fn until(&mut self, within: Duration, what: &str, done: impl Fn(&Self) -> bool) -> Duration {
        let begun = Instant::now();
        while !done(self) {
            assert!(begun.elapsed() < within, "{}: not {what} after {within:?}", self.name);
            match tokio::time::timeout(Duration::from_millis(100), next(&mut self.ws)).await {
                Err(_) => {}
                Ok(Some(ServerMsg::Moved { to })) => self.back(Some(to), within).await,
                Ok(None) => self.back(None, within).await,
                Ok(Some(ServerMsg::PeerJoined { peer } | ServerMsg::PeerUpdated { peer })) => {
                    self.peers.retain(|p| p.id != peer.id);
                    self.peers.push(peer);
                }
                Ok(Some(ServerMsg::PeerLeft { id })) => {
                    self.left.push(id);
                    self.peers.retain(|p| p.id != id);
                }
                Ok(Some(_)) => {}
            }
        }
        begun.elapsed()
    }

    async fn back(&mut self, to: Option<String>, within: Duration) {
        let begun = Instant::now();
        let first = to.unwrap_or_else(|| self.url.clone());
        loop {
            match find(&first, &self.others, &self.room, &self.name, Some(self.place.clone())).await {
                Ok(found) => {
                    let left = std::mem::take(&mut self.left);
                    let id = self.id();
                    *self = Self { left, ..Self::of(found, &self.room.clone(), &self.name.clone()) };
                    assert_eq!(self.id(), id, "{} came back as someone new", self.name);
                    return;
                }
                Err(e) => assert!(begun.elapsed() < within, "{} is not back after {within:?}: {e}", self.name),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn sees(&self, id: PeerId) -> bool {
        self.peers.iter().any(|p| p.id == id)
    }
}

const SOON: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(3600);

#[tokio::test(flavor = "multi_thread")]
async fn a_room_meets_on_its_home_from_any_server() {
    let c = Cluster::new(3, LONG).await;
    for home in 0..3 {
        let room = c.room(home);
        let a = Person::come(&c.ws(0), &room, "a").await;
        let b = Person::come(&c.ws(2), &room, "b").await;
        assert_eq!((c.at(&a.url), c.at(&b.url)), (home as usize, home as usize));
        assert!(b.sees(a.id()));
        assert_eq!(a.others.len(), 2);
    }
    // A room from before groups, whose code says nothing: on number 0.
    assert_eq!(c.at(&Person::come(&c.ws(1), "K7Q29XMB4TQ1", "a").await.url), 0);
    // An app that knows of no other servers stays where it came.
    let (_ws, said) = say(&c.ws(1), &join(&c.room(2), "old", None, None)).await.unwrap();
    assert!(matches!(said, ServerMsg::Welcome { .. }), "{said:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_room_goes_on_when_its_home_goes_down_and_goes_back_after() {
    let mut c = Cluster::new(3, Duration::from_secs(4)).await;
    let room = c.room(1);
    let (mut a, mut b) = (Person::come(&c.ws(1), &room, "a").await, Person::come(&c.ws(1), &room, "b").await);
    let (ia, ib) = (a.id(), b.id());
    c.kill(1);
    let home = c.ws(1);
    tokio::join!(a.until(SOON, "with b elsewhere", |a| a.url != home && a.sees(ib)), b.until(SOON, "with a elsewhere", |b| b.url != home && b.sees(ia)));
    assert_eq!(a.url, b.url);
    let kept = c.at(&a.url);

    // Up again: it sends people to where the room is, and gets the room only after a while.
    c.start(1, 3).await;
    c.ready(1).await;
    let up = Instant::now();
    let mut n = Person::come(&home, &room, "n").await;
    assert_eq!(c.at(&n.url), kept, "split");
    assert!(n.sees(ia) && n.sees(ib));
    let (_, _, took) = tokio::join!(a.until(SOON, "home", |a| a.url == home), b.until(SOON, "home", |b| b.url == home), n.until(SOON, "home", |n| n.url == home));
    assert!(up.elapsed() >= Duration::from_secs(3), "back too soon, {took:?}");
    for p in [&mut a, &mut b, &mut n] {
        p.until(SOON, "with both others", |p| p.peers.len() == 2).await;
        assert!(p.left.is_empty(), "{} was told that someone left", p.name);
    }
    assert_eq!((c.people(1), c.people(kept)), (3, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_taken_out_of_use_gives_its_rooms_away_at_once() {
    let c = Cluster::new(4, LONG).await;
    let mut all = vec![];
    for i in 0..12 {
        let room = c.room(2);
        all.push((Person::come(&c.ws(2), &room, &format!("a{i}")).await, Person::come(&c.ws(2), &room, &format!("b{i}")).await));
    }
    // Asked for on another server's page.
    let said = c.admin(0, r#"{"do":"leave","n":2,"on":true}"#).await;
    assert!(said.contains(r#""leaving":true"#), "{said}");
    let begun = Instant::now();
    let mut kept = HashSet::new();
    let old = c.ws(2);
    for (a, b) in &mut all {
        a.until(SOON, "elsewhere", |a| a.url != old).await;
        b.until(SOON, "elsewhere", |b| b.url != old).await;
        assert_eq!(a.url, b.url);
        assert!(a.sees(b.id()) && a.left.is_empty() && b.left.is_empty());
        kept.insert(c.at(&a.url));
    }
    assert!(begun.elapsed() < Duration::from_secs(5), "{:?}", begun.elapsed());
    assert!(kept.len() > 1, "all on one server");
    assert_eq!(c.people(2), 0);
    let n = Person::come(&old, &all[0].0.room, "n").await;
    assert_eq!(n.url, all[0].0.url);
}

#[tokio::test(flavor = "multi_thread")]
async fn servers_that_lose_each_other_keep_their_own_rooms() {
    let c = Cluster::new(3, LONG).await;
    let room = c.room(1);
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    for x in &c.at {
        x.cut.send_replace(true);
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Nobody can say that most do not see it: by any server one comes to the home.
    let b = Person::come(&c.ws(0), &room, "b").await;
    assert_eq!(b.url, a.url);
    let found = find(&c.ws(0), &[], &room, "n", None).await.map(|f| f.1);
    assert_eq!(found, Ok(c.ws(1)));
    // Nor does one server take the room for who does not reach the home either: that alone proves nothing.
    let (_ws, said) = say(&c.ws(0), &join(&room, "m", None, Some(vec![c.ws(1)]))).await.unwrap();
    assert!(matches!(&said, ServerMsg::Error { message } if message == temp::STARTING), "{said:?}");
    a.until(SOON, "with b", |a| a.sees(b.id())).await;
}

/// Its own places are no strangers to it, however long it runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_takes_its_room_back_from_a_server_that_dies() {
    let mut c = Cluster::with(3, LONG, server::Config { restore_for: Duration::from_secs(3), ..Default::default() }, Duration::from_millis(200)).await;
    let room = c.room(1);
    let (mut a, mut b) = (Person::come(&c.ws(1), &room, "a").await, Person::come(&c.ws(1), &room, "b").await);
    let home = c.ws(1);
    c.admin(0, r#"{"do":"leave","n":1,"on":true}"#).await;
    a.until(SOON, "elsewhere", |a| a.url != home).await;
    b.until(SOON, "elsewhere", |b| b.url != home).await;
    c.admin(0, r#"{"do":"leave","n":1,"on":false}"#).await;
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_ne!(a.url, home);
    c.kill(c.at(&a.url));
    // (`back`: under the same ids.)
    let (ia, ib) = (a.id(), b.id());
    tokio::join!(a.until(SOON, "home with b", |a| a.url == home && a.sees(ib)), b.until(SOON, "home with a", |b| b.url == home && b.sees(ia)));
}

/// Nobody is sent to and fro between the home and the server that had the room a moment ago.
#[tokio::test(flavor = "multi_thread")]
async fn a_room_left_empty_elsewhere_opens_at_its_home() {
    // They ask each other only when there is something new.
    let c = Cluster::with(2, LONG, server::Config::default(), Duration::from_secs(60)).await;
    let room = c.room(1);
    let (old, said) = say(&c.ws(0), &join(&room, "old", None, None)).await.unwrap();
    assert!(matches!(said, ServerMsg::Welcome { .. }), "{said:?}");
    // It answers the pings meanwhile: with no answer for 4 s its place would be kept, and not left.
    let (go, mut told) = tokio::sync::oneshot::channel::<()>();
    let old = tokio::spawn(async move {
        let mut old = old;
        loop {
            tokio::select! {
                _ = &mut told => break old,
                _ = next(&mut old) => {}
            }
        }
    });
    c.admin(0, &format!(r#"{{"do":"delete","room":"{}"}}"#, c.room(0))).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let mut n = Person::come(&c.ws(1), &room, "n").await;
    assert_eq!(n.url, c.ws(0));
    go.send(()).unwrap();
    for ws in [&mut old.await.unwrap(), &mut n.ws] {
        ws.send(Message::Text(ClientMsg::Leave.to_json().into())).await.unwrap();
    }
    let begun = Instant::now();
    while c.people(0) > 0 {
        assert!(begun.elapsed() < SOON, "they did not leave");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(find(&c.ws(0), &[], &room, "m", None).await.map(|f| f.1), Ok(c.ws(1)));
}

/// The way to the home was cut for so long that it let everyone go; they went on elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_that_was_cut_off_takes_back_whom_it_let_go() {
    let mut c = Cluster::with(3, LONG, server::Config { resume_grace: Duration::from_secs(1), ..Default::default() }, Duration::from_millis(200)).await;
    let (room, home) = (c.room(1), c.ws(1));
    let mut a = Person::come(&home, &room, "a").await;
    c.at[1].off.send_replace(true);
    a.until(SOON, "elsewhere", |a| a.url != home).await;
    let until = Instant::now() + SOON;
    while c.people(1) > 0 {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    c.at[1].off.send_replace(false);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_ne!(a.url, home);
    c.kill(c.at(&a.url));
    a.until(SOON, "home", |a| a.url == home).await;
}

/// It has places for them still, but nobody in them: the room stays where they went.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_that_was_away_for_a_moment_does_not_call_its_people_back() {
    let c = Cluster::new(3, LONG).await;
    let (room, home) = (c.room(1), c.ws(1));
    let mut a = Person::come(&home, &room, "a").await;
    c.at[1].off.send_replace(true);
    a.until(SOON, "elsewhere", |a| a.url != home).await;
    assert_eq!(c.people(1), 1, "its place there");
    c.at[1].off.send_replace(false);
    let there = a.url.clone();
    let still = Instant::now() + Duration::from_secs(3);
    a.until(SOON, "done", |_| Instant::now() > still).await;
    assert_eq!(a.url, there);
}

/// One taken out of use and stopped has no say in whether another is down.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_goes_down_after_another_was_retired() {
    let mut c = Cluster::new(3, LONG).await;
    c.admin(0, r#"{"do":"leave","n":2,"on":true}"#).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    c.kill(2);
    let room = c.room(1);
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    c.kill(1);
    let next = c.ws(0);
    a.until(SOON, "on the last one", |a| a.url == next).await;
    // Someone who has not tried the home.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(find(&next, &[], &room, "n", None).await.map(|f| f.1), Ok(next));
}

/// No new process came for the places, so the other servers get the rooms.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_stopped_for_good_gives_its_rooms_away() {
    let c = Cluster::new(3, LONG).await;
    let room = c.room(1);
    let (mut a, home) = (Person::come(&c.ws(1), &room, "a").await, c.ws(1));
    let mut busy = Person::come(&c.ws(1), &room, "busy").await;
    let server = c.nodes[1].as_ref().unwrap().server.clone();
    // Its own address answers itself, as on a host that starts nothing new.
    assert!(!server.hand_over(home.trim_end_matches("/ws").replace("ws://", "http://").as_str(), Duration::from_secs(1)).await);
    c.at.iter().for_each(|a| a.slow.store(true, Ordering::SeqCst));
    let gone = tokio::spawn(async move { server.leave_group(Duration::from_secs(5)).await });
    // Something changes there all the time.
    let mut n = 0;
    let begun = Instant::now();
    while busy.url == home {
        assert!(begun.elapsed() < Duration::from_secs(5), "still there");
        n += 1;
        let _ = busy.ws.send(Message::Text(ClientMsg::SetStreaming { streaming: true, about: Some(n.to_string()) }.to_json().into())).await;
        if let Ok(Some(ServerMsg::Moved { to })) = tokio::time::timeout(Duration::from_millis(5), next(&mut busy.ws)).await {
            busy.back(Some(to), SOON).await;
        }
    }
    a.until(SOON, "elsewhere", |a| a.url != home).await;
    assert!(gone.await.unwrap());
    assert!(a.left.is_empty());
}

/// Their app asks them first whether to go there, and that takes them a while.
#[tokio::test(flavor = "multi_thread")]
async fn who_follows_a_moved_room_late_has_the_same_place() {
    let quick = server::Config { resume_grace: Duration::from_millis(300), given_grace: Duration::from_secs(1), ..Default::default() };
    let c = Cluster::with(3, LONG, quick, Duration::from_millis(200)).await;
    let (room, home) = (c.room(1), c.ws(1));
    let (mut a, mut b) = (Person::come(&home, &room, "a").await, Person::come(&home, &room, "b").await);
    c.admin(0, r#"{"do":"leave","n":1,"on":true}"#).await;
    b.until(SOON, "elsewhere", |b| b.url != home).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(c.people(c.at(&b.url)), 2, "let go too soon");
    let ia = a.id();
    b.until(SOON, "told that a is gone", |b| b.left == [ia]).await;
    // (`back`: under the same id.)
    a.until(SOON, "with b", |a| a.url == b.url).await;
    b.until(SOON, "with a", |b| b.sees(ia)).await;
}

/// Of two servers each decides alone, so a room can be on both; it comes together again.
#[tokio::test(flavor = "multi_thread")]
async fn a_room_split_between_two_servers_comes_together() {
    let c = Cluster::new(2, LONG).await;
    let room = c.room(1);
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    for x in &c.at {
        x.cut.send_replace(true);
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    // The way from b to the home is cut too.
    let (ws, said) = say(&c.ws(0), &join(&room, "b", None, Some(vec![c.ws(1)]))).await.unwrap();
    let mut b = Person::of((ws, c.ws(0), said), &room, "b");
    assert!(!b.sees(a.id()) && a.id() != b.id());
    for x in &c.at {
        x.cut.send_replace(false);
    }
    let (ia, ib) = (a.id(), b.id());
    let (x, y) = tokio::join!(a.until(SOON, "with b", |a| a.sees(ib)), b.until(SOON, "with a", |b| b.sees(ia)));
    assert_eq!((c.at(&a.url), c.at(&b.url)), (1, 1));
    println!("together after {x:?} and {y:?}");
}

/// Its app does not know where else to look: the others come to it.
#[tokio::test(flavor = "multi_thread")]
async fn a_room_comes_to_an_old_app() {
    let mut c = Cluster::new(3, LONG).await;
    let room = c.room(0);
    let mut a = Person::come(&c.ws(0), &room, "a").await;
    c.kill(0);
    let home = c.ws(0);
    a.until(SOON, "elsewhere", |a| a.url != home).await;
    c.start(0, 3).await;
    c.ready(0).await;
    let (ws, said) = say(&home, &join(&room, "old", None, None)).await.unwrap();
    assert!(matches!(said, ServerMsg::Welcome { .. }), "{said:?}");
    let mut old = Person::of((ws, home.clone(), said), &room, "old");
    let (ia, io) = (a.id(), old.id());
    a.until(SOON, "with the old app", |a| a.url == home && a.sees(io)).await;
    old.until(SOON, "with a", |o| o.sees(ia)).await;
}

/// The same code, the same places: whoever is in it notices nothing.
#[tokio::test(flavor = "multi_thread")]
async fn the_owner_moves_a_room_to_another_server() {
    let mut c = Cluster::new(4, LONG).await;
    let (room, other) = (c.room(1), c.room(1));
    let (old, new) = (c.ws(1), c.ws(2));
    let (mut a, mut b) = (Person::come(&old, &room, "a").await, Person::come(&old, &room, "b").await);
    let mut stays = Person::come(&old, &other, "c").await;
    let (ia, ib) = (a.id(), b.id());
    // Asked for on a page of neither.
    let order = |to: u8| format!(r#"{{"do":"move","room":"{room}","to":{to}}}"#);
    let said = c.admin(0, &order(2)).await;
    assert!(said.contains(r#""home":2"#), "{said}");
    let (x, y) = tokio::join!(a.until(SOON, "there", |a| a.url == new && a.sees(ib)), b.until(SOON, "there", |b| b.url == new && b.sees(ia)));
    assert!(x.max(y) < Duration::from_secs(3), "{x:?} {y:?}");
    // By any server one finds it there, also by the one in its code.
    for i in 0..4 {
        let n = Person::come(&c.ws(i), &room, "n").await;
        assert!(n.url == new && n.sees(ia), "by {i}");
    }
    let still = Instant::now() + Duration::from_secs(2);
    stays.until(SOON, "done", |_| Instant::now() > still).await;
    assert_eq!(stays.url, old, "another room went too");

    // Its first server starts anew, and does not call it back.
    c.kill(1);
    c.start(1, 4).await;
    c.ready(1).await;
    assert_eq!(Person::come(&old, &room, "m").await.url, new);
    let still = Instant::now() + Duration::from_secs(2);
    a.until(SOON, "done", |_| Instant::now() > still).await;
    assert_eq!(a.url, new);

    // No server of that number: nothing changes.
    assert!(c.admin(0, &order(7)).await.contains("no such server"));
    // And back, by the page of the server it is on.
    c.admin(2, &order(1)).await;
    a.until(SOON, "back", |a| a.url == old).await;
    b.until(SOON, "back", |b| b.url == old).await;
    assert!(a.left.iter().chain(&b.left).all(|id| ![ia, ib].contains(id)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_room_goes_back_to_its_new_server_after_that_was_down() {
    let mut c = Cluster::new(3, Duration::from_secs(3)).await;
    let (room, new) = (c.room(1), c.ws(2));
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    c.admin(0, &format!(r#"{{"do":"move","room":"{room}","to":2}}"#)).await;
    a.until(SOON, "there", |a| a.url == new).await;
    c.kill(2);
    a.until(SOON, "elsewhere", |a| a.url != new).await;
    let up = Instant::now();
    c.start(2, 3).await;
    a.until(SOON, "on the new one again", |a| a.url == new).await;
    assert!(up.elapsed() > Duration::from_secs(2), "too soon");
}

/// The owner thinks again while the room is on its way: it does not stay at the first one.
#[tokio::test(flavor = "multi_thread")]
async fn a_room_moved_twice_goes_to_the_last_one() {
    let c = Cluster::new(4, LONG).await;
    let (room, last) = (c.room(1), c.ws(3));
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    // (An old app holds it until both changes are known everywhere, and comes back to call it there again.)
    let (mut before, _) = say(&c.ws(1), &join(&room, "old", None, None)).await.unwrap();
    for to in [2, 3] {
        c.admin(0, &format!(r#"{{"do":"move","room":"{room}","to":{to}}}"#)).await;
    }
    before.send(Message::Text(ClientMsg::Leave.to_json().into())).await.unwrap();
    a.until(SOON, "on the last", |a| a.url == last).await;
    let (mut before, _) = say(&c.ws(2), &join(&room, "old", None, None)).await.unwrap();
    let second = c.ws(2);
    a.until(SOON, "with the old app", |a| a.url == second).await;
    before.send(Message::Text(ClientMsg::Leave.to_json().into())).await.unwrap();
    a.until(SOON, "on the last again", |a| a.url == last).await;
}

/// Its new server was taken out of use meanwhile: it is not sent to just any other.
#[tokio::test(flavor = "multi_thread")]
async fn a_moved_room_waits_where_it_is_when_its_new_server_is_taken_out() {
    let c = Cluster::new(4, LONG).await;
    let old = c.ws(1);
    let mut all = vec![];
    for i in 0..6 {
        let room = c.room(1);
        let a = Person::come(&old, &room, &format!("a{i}")).await;
        let (before, _) = say(&old, &join(&room, "old", None, None)).await.unwrap();
        c.admin(0, &format!(r#"{{"do":"move","room":"{room}","to":2}}"#)).await;
        all.push((a, before));
    }
    c.admin(0, r#"{"do":"leave","n":2,"on":true}"#).await;
    // (Where the rooms are, it is heard of a moment later.)
    let heard = Instant::now();
    while !c.admin(1, "").await.contains(r#""leaving":true"#) {
        assert!(heard.elapsed() < SOON, "server 1 did not hear");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for (_, before) in &mut all {
        before.send(Message::Text(ClientMsg::Leave.to_json().into())).await.unwrap();
    }
    let still = Instant::now() + Duration::from_secs(2);
    for (a, _) in &mut all {
        a.until(SOON, "done", |_| Instant::now() > still).await;
        assert_eq!(a.url, old);
    }
    c.admin(0, r#"{"do":"leave","n":2,"on":false}"#).await;
    let new = c.ws(2);
    for (a, _) in &mut all {
        a.until(SOON, "there", |a| a.url == new).await;
    }
}

/// Whoever is asked first whether to go may take minutes to answer.
#[tokio::test(flavor = "multi_thread")]
async fn who_follows_a_room_the_owner_moved_late_has_the_same_place() {
    // (Servers that run for longer than `restore_for`, and do not tell each other much.)
    let quick = server::Config { resume_grace: Duration::from_millis(300), given_grace: Duration::from_secs(1), restore_for: Duration::from_secs(9), ..Default::default() };
    let c = Cluster::with(3, LONG, quick, Duration::from_secs(30)).await;
    tokio::time::sleep(Duration::from_secs(9)).await;
    let (old, new) = (c.ws(1), c.ws(2));
    let mut all = vec![];
    for i in 0..24 {
        let room = c.room(1);
        all.push((Person::come(&old, &room, &format!("a{i}")).await, room));
    }
    // At all moments of its rounds: some go before the new server heard of them in any other way.
    for (_, room) in &all {
        c.admin(1, &format!(r#"{{"do":"move","room":"{room}","to":2}}"#)).await;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(c.people(2), 0, "the places are still kept");
    // (`back`: under the same id.)
    for (a, _) in &mut all {
        a.until(SOON, "there", |a| a.url == new).await;
    }
}

/// An app that goes nowhere else would lose the room, so the room waits for it to leave.
#[tokio::test(flavor = "multi_thread")]
async fn a_room_with_an_old_app_moves_once_that_left() {
    let c = Cluster::new(3, LONG).await;
    let (room, old, new) = (c.room(1), c.ws(1), c.ws(2));
    let mut a = Person::come(&old, &room, "a").await;
    let (mut before, said) = say(&old, &join(&room, "old", None, None)).await.unwrap();
    assert!(matches!(said, ServerMsg::Welcome { .. }), "{said:?}");
    let said = c.admin(0, &format!(r#"{{"do":"move","room":"{room}","to":2}}"#)).await;
    let state: serde_json::Value = serde_json::from_str(said.split("\r\n\r\n").last().unwrap()).unwrap();
    let place = &state["rooms"].as_array().unwrap().iter().find(|r| r["room"] == *room).expect("not shown")["place"];
    assert_eq!(*place, serde_json::json!({ "home": 2, "at": 1, "stays": true }));
    let still = Instant::now() + Duration::from_secs(2);
    a.until(SOON, "done", |_| Instant::now() > still).await;
    assert_eq!(a.url, old, "without the old app");
    before.send(Message::Text(ClientMsg::Leave.to_json().into())).await.unwrap();
    a.until(SOON, "there", |a| a.url == new).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_room_is_closed_on_every_server() {
    let mut c = Cluster::new(3, LONG).await;
    let room = c.room(1);
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    let shows = c.admin(0, "").await;
    assert!(shows.contains(&room) && shows.contains(r#""people":1"#), "server 0 does not show the room of server 1: {shows}");
    c.kill(2);
    c.admin(0, &format!(r#"{{"do":"delete","room":"{room}"}}"#)).await;
    let said = tokio::time::timeout(Duration::from_secs(5), next(&mut a.ws)).await.unwrap();
    assert!(matches!(&said, Some(ServerMsg::Error { message }) if message == temp::ENDED), "{said:?}");
    // One that was down learns of it before it lets anybody in.
    c.start(2, 3).await;
    let until = Instant::now() + SOON;
    loop {
        // (As an old app, which it does not send to another server.)
        let (_ws, said) = say(&c.ws(2), &join(&room, "n", None, None)).await.unwrap();
        match said {
            ServerMsg::Error { message } if message == temp::ENDED => break,
            ServerMsg::Error { message } if message == temp::STARTING => {}
            other => panic!("let in: {other:?}"),
        }
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Asks on one connection.
async fn ask(ws: &mut Ws, m: ClientMsg) -> ServerMsg {
    ws.send(Message::Text(m.to_json().into())).await.unwrap();
    next(ws).await.expect("no answer")
}

/// A changed password holds on the next server from the moment its maker hears that it is set.
#[tokio::test(flavor = "multi_thread")]
async fn a_password_changed_as_the_server_dies_holds_on_the_next() {
    use protocol::make;
    let mut c = Cluster::new(3, LONG).await;
    let (mut ws, said) = say(&c.ws(1), &ClientMsg::Create { answer: None, locked: true }).await.unwrap();
    let ServerMsg::Task { task, bits } = said else { panic!("{said:?}") };
    let ServerMsg::Created { room, key } = ask(&mut ws, ClientMsg::Create { answer: make::solve(&task, bits), locked: true }).await else { panic!() };
    let (old, new) = (make::lock(&room, "the old password"), make::lock(&room, "the new password"));
    let set = |lock: &str| ClientMsg::Lock { room: room.clone(), key: key.clone().unwrap(), lock: Some(lock.into()) };
    let with = |lock: Option<&str>, resume: Option<Resume>, tried: Vec<String>| match join(&room, "p", resume, Some(tried)) {
        ClientMsg::Join { room, name, title, resume, pass, hidden, back, tried, .. } => ClientMsg::Join { room, name, title, resume, pass, hidden, back, tried, lock: lock.map(String::from) },
        _ => unreachable!(),
    };
    assert_eq!(ask(&mut ws, set(&old)).await, ServerMsg::Locked { room: room.clone(), locked: true });
    let (_member, said) = say(&c.ws(1), &with(Some(&old), None, vec![])).await.unwrap();
    let ServerMsg::Welcome { id, token, .. } = said else { panic!("{said:?}") };
    let place = Resume { id, token: token.unwrap() };
    // (Places say when they were given in whole seconds.)
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(ask(&mut ws, set(&new)).await, ServerMsg::Locked { room: room.clone(), locked: true });
    let home = c.ws(1);
    c.kill(1);

    // The room's next server, once the others agree that its home is down.
    let until = Instant::now() + SOON;
    let mut at = c.ws(0);
    let mut _ws = loop {
        match say(&at, &with(Some(&new), None, vec![home.clone()])).await {
            Some((ws, ServerMsg::Welcome { .. })) => break ws,
            Some((_, ServerMsg::Moved { to })) if to != home => at = to,
            Some((_, ServerMsg::Moved { .. } | ServerMsg::Error { .. })) => {}
            other => panic!("{:?}", other.map(|o| o.1)),
        }
        assert!(Instant::now() < until, "not let in with the new password");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let refused = |said: Option<(Ws, ServerMsg)>| matches!(said, Some((_, ServerMsg::Error { message })) if message == temp::WRONG_PASSWORD || message == temp::LOCKED);
    assert!(refused(say(&at, &with(Some(&old), None, vec![home.clone()])).await), "the old password opens it");
    assert!(refused(say(&at, &with(None, Some(place), vec![home.clone()])).await), "a place from before the change opens it");
}

/// Ten servers, three of them down at once.
#[tokio::test(flavor = "multi_thread")]
async fn three_of_ten_servers_go_down_at_once() {
    let mut c = Cluster::new(10, LONG).await;
    let mut all = vec![];
    for home in 0..10 {
        let room = c.room(home);
        all.push((Person::come(&c.ws(home as usize), &room, "a").await, Person::come(&c.ws(home as usize), &room, "b").await));
    }
    let down = [2, 5, 9].map(|i| {
        c.kill(i);
        c.ws(i)
    });
    let work: Vec<_> = all.into_iter().map(|(mut a, mut b)| {
        let down = down.clone();
        tokio::spawn(async move {
            let (ia, ib) = (a.id(), b.id());
            let (was, hit) = (a.url.clone(), down.contains(&a.url));
            let (d, e) = (down.clone(), down);
            let (x, y) = tokio::join!(a.until(SOON, "with b", |a| !d.contains(&a.url) && a.sees(ib)), b.until(SOON, "with a", |b| !e.contains(&b.url) && b.sees(ia)));
            assert_eq!(a.url, b.url);
            assert!(hit || a.url == was, "a room whose server is well went away");
            assert!(a.left.is_empty() && b.left.is_empty());
            x.max(y)
        })
    }).collect();
    let mut most = Duration::ZERO;
    for w in work {
        most = most.max(w.await.unwrap());
    }
    println!("all together after {most:?}");
}

/// One that comes and goes gets no rooms back before it has been up for a while, so nobody is sent to and fro.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_comes_and_goes_does_not_drag_its_rooms_along() {
    let mut c = Cluster::new(3, Duration::from_secs(6)).await;
    let room = c.room(1);
    let (mut a, mut b) = (Person::come(&c.ws(1), &room, "a").await, Person::come(&c.ws(1), &room, "b").await);
    let (ia, ib, home) = (a.id(), b.id(), c.ws(1));
    c.kill(1);
    tokio::join!(a.until(SOON, "with b elsewhere", |a| a.url != home && a.sees(ib)), b.until(SOON, "with a elsewhere", |b| b.url != home && b.sees(ia)));
    let kept = a.url.clone();
    for _ in 0..3 {
        c.start(1, 3).await;
        c.ready(1).await;
        let up = Instant::now();
        for p in [&mut a, &mut b] {
            p.until(SOON, "there for a second", |_| up.elapsed() > Duration::from_millis(1000)).await;
            assert_eq!(p.url, kept);
        }
        c.kill(1);
        for p in [&mut a, &mut b] {
            p.until(SOON, "there for another", |_| up.elapsed() > Duration::from_millis(2500)).await;
            assert!(p.url == kept && p.left.is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_server_is_heard_of_by_those_that_run() {
    let mut c = Cluster::new(3, LONG).await;
    let room = c.room(1);
    let mut a = Person::come(&c.ws(1), &room, "a").await;
    c.at.push(Address::new().await);
    c.nodes.push(None);
    c.start(3, 4).await;
    c.ready(3).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let theirs = Person::come(&c.ws(0), &c.room(3), "n").await;
    assert_eq!(c.at(&theirs.url), 3, "server 0 was not told of it in its settings");
    a.until(Duration::from_millis(500), "there", |_| true).await;
    assert_eq!(c.at(&Person::come(&c.ws(3), &room, "b").await.url), 1, "a room that was there stays");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_is_no_server_of_the_group() {
    let c = Cluster::new(2, LONG).await;
    let ask = |auth: String| {
        let port = c.at[0].port;
        async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("POST /group HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: {auth}\r\nContent-Length: 2\r\n\r\n{{}}").as_bytes()).await.unwrap();
            let mut all = String::new();
            s.read_to_string(&mut all).await.unwrap();
            all
        }
    };
    for auth in ["", "x y z", &format!("{} 00 00", temp::now())] {
        assert!(ask(auth.into()).await.starts_with("HTTP/1.1 403"), "{auth}");
    }
}
