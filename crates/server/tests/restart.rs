//! An update of the server, as the hosting service does it, with real server processes: the new
//! one starts, the address moves to it while old connections stay, then the old one gets SIGTERM.
#![cfg(unix)]

use futures_util::{SinkExt, StreamExt};
use protocol::{Back, ClientMsg, PeerId, PeerInfo, Resume, ServerMsg};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const SECRET: &str = "test-secret-only-for-these-tests";
const ROOM: &str = "K7Q29XMB4TQ1";

/// The public address: each new connection goes to the server it leads to now.
struct Address {
    port: u16,
    to: Arc<Mutex<u16>>,
}

impl Address {
    async fn new(to: u16) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (port, to) = (l.local_addr().unwrap().port(), Arc::new(Mutex::new(to)));
        let now = to.clone();
        tokio::spawn(async move {
            while let Ok((mut from, _)) = l.accept().await {
                let to = *now.lock().unwrap();
                tokio::spawn(async move {
                    if let Ok(mut s) = TcpStream::connect(("127.0.0.1", to)).await {
                        let _ = tokio::io::copy_bidirectional(&mut from, &mut s).await;
                    }
                });
            }
        });
        Self { port, to }
    }
}

struct Process(Child, u16);

impl Process {
    /// `address`: the public one; None: it has none to hand over to.
    async fn start(address: Option<u16>, secret: &str) -> Self {
        // The free port may be taken by the time the server binds it: then another.
        loop {
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let mut child = Command::new(env!("CARGO_BIN_EXE_server"))
                .arg(format!("127.0.0.1:{port}"))
                .env("STREAMER_TEMP_SECRET", secret)
                .env("STREAMER_KEEP_ALIVE_URL", "")
                .env("STREAMER_HANDOFF_URL", address.map_or(String::new(), |p| format!("http://127.0.0.1:{p}")))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
            if lines.any(|l| l.contains("listening on")) {
                std::thread::spawn(move || lines.for_each(|l| println!("{port}: {l}")));
                return Self(child, port);
            }
            child.wait().unwrap();
        }
    }

    fn ask_to_stop(&self) {
        assert!(Command::new("kill").args(["-TERM", &self.0.id().to_string()]).status().unwrap().success());
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    id: PeerId,
    token: String,
    peers: Vec<PeerInfo>,
    title: Option<String>,
}

impl Client {
    async fn join(port: u16, name: &str, title: Option<&str>, resume: Option<Resume>) -> Self {
        Self::join_hidden(port, name, title, resume, None).await
    }

    async fn join_hidden(port: u16, name: &str, title: Option<&str>, resume: Option<Resume>, hidden: Option<bool>) -> Self {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/ws")).await.unwrap();
        let join = ClientMsg::Join { room: ROOM.into(), name: name.into(), title: title.map(String::from), resume, pass: vec![], hidden, lock: None, back: None, tried: None };
        ws.send(Message::Text(join.to_json().into())).await.unwrap();
        match next(&mut ws).await {
            Some(ServerMsg::Welcome { id, token, peers, title, .. }) => Self { ws, id, token: token.unwrap(), peers, title },
            other => panic!("expected welcome, got {other:?}"),
        }
    }

    async fn send(&mut self, m: ClientMsg) {
        self.ws.send(Message::Text(m.to_json().into())).await.unwrap();
    }

    async fn next(&mut self) -> ServerMsg {
        next(&mut self.ws).await.expect("the connection ended")
    }

    /// Waits for the connection to break; nothing may be said before that.
    async fn broken(&mut self) {
        assert_eq!(next(&mut self.ws).await, None, "told something before the break");
    }

    /// As the apps come back: the token of the first Welcome, the place's id.
    async fn back(&self, port: u16, name: &str) -> Self {
        Self::join(port, name, None, Some(Resume { id: self.id, token: self.token.clone() })).await
    }

    async fn quiet(&mut self) {
        let said = tokio::time::timeout(Duration::from_millis(500), next(&mut self.ws)).await;
        assert!(said.is_err(), "told something: {said:?}");
    }
}

/// The next message; None: the connection ended.
async fn next(ws: &mut WebSocketStream<MaybeTlsStream<TcpStream>>) -> Option<ServerMsg> {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("nothing for 10 s") {
            Some(Ok(Message::Text(t))) => return Some(protocol::parse_server(&t).unwrap()),
            Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
            Some(Ok(_)) => continue,
        }
    }
}

fn peer(c: &Client, name: &str, streaming: bool) -> PeerInfo {
    PeerInfo { id: c.id, name: name.into(), streaming, hidden: false, meets_hidden: false, about: None }
}

/// A streamer and a viewer in a named room.
async fn two(port: u16) -> (Client, Client) {
    let mut host = Client::join(port, "host", Some("Friends"), None).await;
    host.send(ClientMsg::SetStreaming { streaming: true, about: None }).await;
    let mut viewer = Client::join(port, "viewer", None, None).await;
    if !viewer.peers[0].streaming {
        assert!(matches!(viewer.next().await, ServerMsg::PeerUpdated { .. }));
    }
    viewer.send(ClientMsg::Subscribe { streamer: host.id, quality: None }).await;
    assert!(matches!(host.next().await, ServerMsg::PeerJoined { .. }));
    assert_eq!(host.next().await, ServerMsg::SubscribeRequest { viewer: viewer.id, quality: None });
    (host, viewer)
}

#[tokio::test]
async fn an_update_keeps_everyones_place() {
    let address = Address::new(0).await;
    let old = Process::start(Some(address.port), SECRET).await;
    *address.to.lock().unwrap() = old.1;
    let (mut host, mut viewer) = two(address.port).await;

    let new = Process::start(Some(address.port), SECRET).await;
    // Asked to stop a little before the address moves: it waits, and nobody's connection breaks.
    old.ask_to_stop();
    host.quiet().await;
    *address.to.lock().unwrap() = new.1;
    // Someone may come to the new server first, and meets the others there.
    let mut early = Client::join(address.port, "early", None, None).await;
    host.broken().await;
    viewer.broken().await;
    let mut met = early.peers.clone();
    while met.len() < 2 {
        match early.next().await {
            ServerMsg::PeerJoined { peer } => met.push(peer),
            other => panic!("unexpected {other:?}"),
        }
    }
    met.sort_by_key(|p| p.id);
    assert_eq!(met, [peer(&host, "host", true), peer(&viewer, "viewer", false)]);

    // The first one back already sees the other, so its app keeps their voice and stream.
    let mut host2 = host.back(address.port, "host").await;
    assert_eq!((host2.id, host2.title.as_deref()), (host.id, Some("Friends")));
    assert!(host2.peers.contains(&peer(&viewer, "viewer", false)) && host2.peers.contains(&peer(&early, "early", false)), "{:?}", host2.peers);
    let mut viewer2 = viewer.back(address.port, "viewer").await;
    assert_eq!(viewer2.id, viewer.id);
    assert!(viewer2.peers.contains(&peer(&host, "host", true)), "the stream is still on: {:?}", viewer2.peers);
    // Nobody hears of any of it.
    host2.quiet().await;
    early.quiet().await;
    // The watch is known too.
    viewer2.send(ClientMsg::Unsubscribe { streamer: host.id }).await;
    assert_eq!(host2.next().await, ServerMsg::UnsubscribeRequest { viewer: viewer.id });
}

/// An update of the server shows nobody a hidden member, before they come back or after.
#[tokio::test]
async fn an_update_keeps_the_hidden_hidden() {
    let address = Address::new(0).await;
    let old = Process::start(Some(address.port), SECRET).await;
    *address.to.lock().unwrap() = old.1;
    let mut seen = Client::join(address.port, "seen", None, None).await;
    let mut hidden = Client::join_hidden(address.port, "hidden", None, None, Some(true)).await;
    let new = Process::start(Some(address.port), SECRET).await;
    old.ask_to_stop();
    *address.to.lock().unwrap() = new.1;
    let mut early = Client::join(address.port, "early", None, None).await;
    seen.broken().await;
    hidden.broken().await;
    if early.peers.is_empty() {
        assert_eq!(early.next().await, ServerMsg::PeerJoined { peer: peer(&seen, "seen", false) });
    }
    assert!(early.peers.iter().all(|p| p.name == "seen"), "{:?}", early.peers);
    let back = Client::join_hidden(address.port, "hidden", None, Some(Resume { id: hidden.id, token: hidden.token.clone() }), Some(true)).await;
    assert_eq!((back.id, back.peers.len()), (hidden.id, 2));
    early.quiet().await;
}

/// The next message to `room` as one who lost its server: its place, made anew or refused.
async fn restore(port: u16, room: &str, name: &str, place: &Resume, back: Back) -> (WebSocketStream<MaybeTlsStream<TcpStream>>, ServerMsg) {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/ws")).await.unwrap();
    let join = ClientMsg::Join { room: room.into(), name: name.into(), title: Some("Friends".into()), resume: Some(place.clone()), pass: vec![], hidden: None, lock: None, back: Some(back), tried: None };
    ws.send(Message::Text(join.to_json().into())).await.unwrap();
    let said = next(&mut ws).await.unwrap();
    (ws, said)
}

/// The server is killed: no place is given away. The next one knows them by their tokens.
#[tokio::test]
async fn a_server_that_died_gives_everyone_the_same_place() {
    let old = Process::start(None, SECRET).await;
    let (mut host, mut viewer) = two(old.1).await;
    drop(old);
    host.broken().await;
    viewer.broken().await;
    let new = Process::start(None, SECRET).await;
    let place = |c: &Client| Resume { id: c.id, token: c.token.clone() };

    // The viewer first, and it stopped watching meanwhile: the streamer is yet to come.
    let (mut v, said) = restore(new.1, ROOM, "viewer", &place(&viewer), Back { only: true, ..Back::default() }).await;
    let ServerMsg::Welcome { id, peers, title, restored, token, .. } = said else { panic!("{said:?}") };
    assert_eq!((id, peers, title.as_deref(), restored), (viewer.id, vec![], Some("Friends"), true));
    assert_eq!(token.as_ref(), Some(&viewer.token), "good for the next time too");
    v.send(Message::Text(ClientMsg::Unsubscribe { streamer: host.id }.to_json().into())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Its first answer may have been lost with the connection: said once more.
    drop(v);
    let (mut v, said) = restore(new.1, ROOM, "viewer", &place(&viewer), Back { only: true, ..Back::default() }).await;
    assert!(matches!(&said, ServerMsg::Welcome { id, restored: true, .. } if *id == viewer.id), "{said:?}");
    let (mut h, said) = restore(new.1, ROOM, "host", &place(&host), Back { only: true, streaming: true, ..Back::default() }).await;
    assert!(matches!(&said, ServerMsg::Welcome { id, peers, restored: true, .. } if *id == host.id && peers == &[peer(&viewer, "viewer", false)]), "{said:?}");
    assert_eq!(next(&mut v).await, Some(ServerMsg::PeerJoined { peer: peer(&host, "host", true) }));
    assert_eq!(next(&mut h).await, Some(ServerMsg::UnsubscribeRequest { viewer: viewer.id }));
    // Watched on: asked for again, and stopped now that both are here.
    v.send(Message::Text(ClientMsg::Subscribe { streamer: host.id, quality: None }.to_json().into())).await.unwrap();
    assert_eq!(next(&mut h).await, Some(ServerMsg::SubscribeRequest { viewer: viewer.id, quality: None }));
    for _ in 0..2 {
        v.send(Message::Text(ClientMsg::Unsubscribe { streamer: host.id }.to_json().into())).await.unwrap();
        assert_eq!(next(&mut h).await, Some(ServerMsg::UnsubscribeRequest { viewer: viewer.id }), "also where this server knows of no watching");
    }
    // Who left this server has no place any more.
    v.send(Message::Text(ClientMsg::Leave.to_json().into())).await.unwrap();
    assert_eq!(next(&mut h).await, Some(ServerMsg::PeerLeft { id: viewer.id }));
    let said = restore(new.1, ROOM, "viewer", &place(&viewer), Back { only: true, ..Back::default() }).await.1;
    assert_eq!(said, ServerMsg::Error { message: protocol::PLACE_GONE.into() });

    // Not in another room, not with a word changed, and not under another's id.
    let mut forged = place(&host);
    forged.token.pop();
    let other = Resume { id: host.id + 1000, token: host.token.clone() };
    let left = Resume { id: viewer.id, token: viewer.token.clone() };
    for (room, place) in [("GT7GSGEHZY96", &left), (ROOM, &forged), (ROOM, &other)] {
        let only = restore(new.1, room, "x", place, Back { only: true, ..Back::default() }).await.1;
        assert_eq!(only, ServerMsg::Error { message: protocol::PLACE_GONE.into() }, "{room}");
    }
    let (_ws, said) = restore(new.1, "GT7GSGEHZY96", "x", &left, Back { streaming: true, ..Back::default() }).await;
    assert!(matches!(&said, ServerMsg::Welcome { id, restored: false, .. } if *id != viewer.id), "{said:?}");
}

/// Another secret at the address, or an unsigned request: no places, and the old one still ends.
#[tokio::test]
async fn places_are_taken_only_from_ones_own_server() {
    let address = Address::new(0).await;
    let mut old = Process::start(Some(address.port), SECRET).await;
    *address.to.lock().unwrap() = old.1;
    let (mut host, _viewer) = two(address.port).await;
    let new = Process::start(Some(address.port), "another-secret-of-another-owner").await;
    *address.to.lock().unwrap() = new.1;

    let url = format!("http://127.0.0.1:{}/handoff", new.1);
    let unsigned = tokio::task::spawn_blocking(move || {
        let agent = ureq::Agent::from(ureq::Agent::config_builder().http_status_as_error(false).build());
        agent.post(&url).header("Authorization", "00").send("{}").unwrap().status().as_u16()
    });
    assert_eq!(unsigned.await.unwrap(), 403);

    let asked = Instant::now();
    old.ask_to_stop();
    let mut ended = false;
    while !ended && asked.elapsed() < Duration::from_secs(28) {
        // Reading answers the server's pings, as an app does.
        let _ = tokio::time::timeout(Duration::from_millis(200), host.ws.next()).await;
        ended = old.0.try_wait().unwrap().is_some();
    }
    assert!(ended, "the old server must end before the host kills it at 30 s");
    let back = host.back(address.port, "host").await;
    assert_ne!(back.id, host.id);
    assert!(back.peers.is_empty());
}

/// The answer to a request that names a 2 MB body and sends none of it; "": none within 2 s. The
/// connection, for as long as the request is to last.
async fn ask_without_a_body(port: u16, auth: &str) -> (String, TcpStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    s.write_all(format!("POST /handoff HTTP/1.1\r\nHost: x\r\nAuthorization: {auth}\r\nContent-Length: 2000000\r\n\r\n").as_bytes()).await.unwrap();
    let mut b = [0; 12];
    let n = tokio::time::timeout(Duration::from_secs(2), s.read(&mut b)).await.map_or(0, |n| n.unwrap());
    (String::from_utf8_lossy(&b[..n]).into_owned(), s)
}

/// A stranger is refused before the body, and even our own servers' bodies are read one at a time.
#[tokio::test]
async fn bodies_are_not_held_for_strangers() {
    use hmac::Mac;
    let server = Process::start(None, SECRET).await;
    let at = protocol::temp::now();
    let sign = |at: u64| {
        let mut m = hmac::Hmac::<sha2::Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
        m.update(format!("backseat-handoff-v1:{at}").as_bytes());
        m.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let ours = format!("{at} {} 00", sign(at));
    for stranger in ["00".to_string(), format!("{at} 00 00"), format!("{} {} 00", at - 100, sign(at - 100))] {
        assert_eq!(ask_without_a_body(server.1, &stranger).await.0, "HTTP/1.1 403", "{stranger}");
    }
    let (said, first) = ask_without_a_body(server.1, &ours).await;
    assert_eq!(said, "", "it waits for the body");
    assert_eq!(ask_without_a_body(server.1, &ours).await.0, "HTTP/1.1 503");
    // The turn is free again once the first one is gone.
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ask_without_a_body(server.1, &ours).await.0, "");
}

/// With nobody to hand over to, it ends at once.
#[tokio::test]
async fn a_server_with_no_address_stops_at_once() {
    let mut old = Process::start(None, SECRET).await;
    let (mut host, _viewer) = two(old.1).await;
    old.ask_to_stop();
    let asked = Instant::now();
    host.broken().await;
    old.0.wait().unwrap();
    assert!(asked.elapsed() < Duration::from_secs(2));
}
