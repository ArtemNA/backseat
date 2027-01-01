//! Many rooms over one connection (`protocol::many`), against a real server on localhost.

use futures_util::{SinkExt, StreamExt};
use protocol::many::{read, write, ASK, HELLO, MAX_LINES};
use protocol::{ClientMsg, PeerId, Resume, ServerMsg};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

async fn start() -> String {
    start_with(server::Config::default()).await
}

async fn start_with(cfg: server::Config) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = server::Config { resume_grace: Duration::from_millis(300), idle_timeout: Duration::from_secs(1), ping_interval: Duration::from_millis(300), ..cfg };
    tokio::spawn(server::serve(listener, server::Server::new(cfg)));
    format!("ws://{addr}/ws")
}

fn join(room: &str, name: &str) -> ClientMsg {
    ClientMsg::Join { room: room.into(), name: name.into(), title: None, resume: None, pass: vec![], hidden: Some(false), lock: None, back: None, tried: None }
}

struct Client(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Client {
    async fn open(url: &str) -> Self {
        let mut c = Self(tokio_tungstenite::connect_async(format!("{url}?{ASK}")).await.unwrap().0);
        assert_eq!(c.frame().await.as_deref(), Some(HELLO), "before anything else");
        c
    }

    async fn send(&mut self, line: u32, m: &ClientMsg) {
        self.text(write(line, &m.to_json())).await;
    }

    async fn text(&mut self, text: String) {
        self.0.send(Message::Text(text.into())).await.unwrap();
    }

    /// The next text frame; None: the connection is closed.
    async fn frame(&mut self) -> Option<String> {
        loop {
            match tokio::time::timeout(Duration::from_secs(3), self.0.next()).await.expect("nothing within 3 s") {
                Some(Ok(Message::Text(t))) => return Some(t.to_string()),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
                _ => {}
            }
        }
    }

    /// The next message and its line; None: that line is closed.
    async fn next(&mut self) -> (u32, Option<ServerMsg>) {
        let text = self.frame().await.expect("closed");
        let (line, m) = read(&text).unwrap();
        (line, m.map(|m| protocol::parse_server(m).unwrap()))
    }

    async fn welcome(&mut self) -> (u32, PeerId, Resume) {
        match self.next().await {
            (line, Some(ServerMsg::Welcome { id, token, .. })) => (line, id, Resume { id, token: token.unwrap() }),
            other => panic!("expected a welcome, got {other:?}"),
        }
    }

    /// Nothing but pings comes for `ms`.
    async fn quiet(&mut self, ms: u64) {
        let end = tokio::time::Instant::now() + Duration::from_millis(ms);
        while let Ok(m) = tokio::time::timeout_at(end, self.0.next()).await {
            assert!(matches!(m, Some(Ok(Message::Ping(_) | Message::Pong(_)))), "{m:?}");
        }
    }
}

/// The other rooms are joined with nothing waited for in between, and each hears only its own.
#[tokio::test]
async fn rooms_share_a_connection_and_nothing_else() {
    let url = start().await;
    let (mut a, mut b) = (Client::open(&url).await, Client::open(&url).await);
    let mut ids = HashMap::new();
    for c in [&mut a, &mut b] {
        for line in 0..5 {
            c.send(line, &join(&format!("R{line}"), "x")).await;
        }
        ids.clear();
        for _ in 0..5 {
            let (line, id, _) = c.welcome().await;
            ids.insert(line, id);
        }
    }
    assert_eq!(ids.len(), 5);
    b.send(3, &ClientMsg::SetStreaming { streaming: true, about: None }).await;
    // The order holds in a line, not between them.
    let mut heard = HashMap::new();
    let mut updated = None;
    while heard.len() < 5 || updated.is_none() {
        match a.next().await {
            (line, Some(ServerMsg::PeerJoined { peer })) => assert_eq!(heard.insert(line, peer.id), None),
            (line, Some(ServerMsg::PeerUpdated { peer })) => assert_eq!(updated.replace((line, peer.id)), None),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((heard, updated), (ids.clone(), Some((3, ids[&3]))));
    // A room of another line is not in reach.
    a.send(2, &ClientMsg::Signal { to: ids[&3], kind: "x".into(), payload: String::new() }).await;
    assert_eq!(a.next().await, (2, Some(ServerMsg::Error { message: protocol::no_peer(ids[&3]) })));
}

/// One is left, also the first: the others stay, and its number does not come back.
#[tokio::test]
async fn a_line_closes_alone() {
    let url = start().await;
    let (mut a, mut b) = (Client::open(&url).await, Client::open(&url).await);
    for line in 0..2 {
        b.send(line, &join(&format!("R{line}"), "b")).await;
        b.welcome().await;
        a.send(line, &join(&format!("R{line}"), "a")).await;
        a.welcome().await;
        assert!(matches!(b.next().await, (l, Some(ServerMsg::PeerJoined { .. })) if l == line));
    }
    a.send(0, &ClientMsg::Leave).await;
    a.text("0".into()).await;
    assert!(matches!(b.next().await, (0, Some(ServerMsg::PeerLeft { .. }))));
    assert_eq!(a.next().await, (0, None));
    a.send(0, &join("R0", "a")).await;
    // Longer than the silence after which a client is dropped: the pongs keep the other line.
    tokio::join!(a.quiet(1500), b.quiet(1500));
    a.send(1, &ClientMsg::SetStreaming { streaming: true, about: None }).await;
    assert!(matches!(b.next().await, (1, Some(ServerMsg::PeerUpdated { .. }))));
}

/// A refused room is said to be refused on its line, which can still join another.
#[tokio::test]
async fn an_error_stays_on_its_line() {
    let url = start().await;
    let mut a = Client::open(&url).await;
    a.send(0, &join("R", "a")).await;
    a.welcome().await;
    a.send(1, &join("", "a")).await;
    assert!(matches!(a.next().await, (1, Some(ServerMsg::Error { .. }))));
    a.send(1, &join("S", "a")).await;
    assert_eq!(a.welcome().await.0, 1);
}

/// After a break each room's place is taken back, over a new connection of many or one of its own.
#[tokio::test]
async fn every_place_is_taken_back() {
    let url = start().await;
    let mut other = Client::open(&url).await;
    for line in 0..3 {
        other.send(line, &join(&format!("R{line}"), "o")).await;
        other.welcome().await;
    }
    let mut a = Client::open(&url).await;
    let mut places = vec![];
    for line in 0..3 {
        a.send(line, &join(&format!("R{line}"), "a")).await;
        places.push(a.welcome().await.2);
        assert!(matches!(other.next().await, (_, Some(ServerMsg::PeerJoined { .. }))));
    }
    drop(a);
    let mut a = Client::open(&url).await;
    for (line, place) in places.iter().enumerate() {
        let ClientMsg::Join { room, name, title, pass, hidden, .. } = join(&format!("R{line}"), "a") else { unreachable!() };
        a.send(line as u32 + 4, &ClientMsg::Join { room, name, title, resume: Some(place.clone()), pass, hidden, lock: None, back: None, tried: None }).await;
        assert_eq!(a.welcome().await.1, place.id);
    }
    other.quiet(600).await;
    // Broken for good: gone from every room.
    drop(a);
    for _ in 0..3 {
        assert!(matches!(other.next().await, (_, Some(ServerMsg::PeerLeft { .. }))));
    }
}

#[tokio::test]
async fn no_more_lines_than_allowed() {
    let url = start().await;
    let mut a = Client::open(&url).await;
    let n = MAX_LINES as u32;
    for line in 0..n {
        a.send(line, &join("", "a")).await;
        assert!(matches!(a.next().await, (_, Some(ServerMsg::Error { .. }))));
    }
    a.send(n, &join("R", "a")).await;
    assert_eq!(a.next().await, (n, None));
    a.text("7".into()).await;
    assert_eq!(a.next().await, (7, None));
    a.send(n + 1, &join("R", "a")).await;
    assert_eq!(a.welcome().await.0, n + 1);
}

/// Lines have a limit of their own, all connections together: one more is closed alone, its
/// connection goes on, and a line that ends makes room. They take no place of a connection.
#[tokio::test]
async fn lines_are_counted_apart_from_connections() {
    let url = start_with(server::Config { max_connections: 2, max_lines: 5, ..server::Config::default() }).await;
    let (mut a, mut b) = (Client::open(&url).await, Client::open(&url).await);
    for line in 0..4 {
        a.send(line, &join(&format!("room {line}"), "Ann")).await;
        assert_eq!(a.welcome().await.0, line);
    }
    b.send(0, &join("room 0", "Bob")).await;
    b.welcome().await;
    assert!(matches!(a.next().await, (0, Some(ServerMsg::PeerJoined { .. }))));
    b.send(1, &join("room 1", "Bob")).await;
    assert_eq!(b.next().await, (1, None), "one line too many");
    b.send(0, &ClientMsg::SetStreaming { streaming: true, about: None }).await;
    assert!(matches!(a.next().await, (0, Some(ServerMsg::PeerUpdated { .. }))), "the rest of the connection goes on");
    a.send(3, &ClientMsg::Leave).await;
    assert_eq!(a.next().await, (3, None));
    b.send(2, &join("room 1", "Bob")).await;
    assert_eq!(b.welcome().await.0, 2);
    // Two connections are all there may be, whichever way they come.
    for ask in ["", "?many=1"] {
        assert!(tokio_tungstenite::connect_async(format!("{url}{ask}")).await.is_err(), "a third connection");
    }
}

/// A flood on one line closes it, one over lines that are closed closes the connection.
#[tokio::test]
async fn a_flood_is_cut_off() {
    let url = start().await;
    let mut a = Client::open(&url).await;
    for line in 0..2 {
        a.send(line, &join(&format!("R{line}"), "a")).await;
        a.welcome().await;
    }
    // Again if the burst fell into two of the server's seconds.
    let mut closed = false;
    for _ in 0..5 {
        for _ in 0..server::MAX_MSGS_PER_SEC + 50 {
            a.send(1, &ClientMsg::Alive).await;
        }
        let end = tokio::time::Instant::now() + Duration::from_millis(1100);
        while let Ok(m) = tokio::time::timeout_at(end, a.0.next()).await {
            match m {
                Some(Ok(Message::Text(t))) => closed |= t.as_str() == "1",
                Some(Ok(_)) => {}
                other => panic!("the whole connection: {other:?}"),
            }
        }
        if closed {
            break;
        }
    }
    assert!(closed, "let through");
    a.send(0, &join("R0", "a")).await;
    assert!(matches!(a.next().await, (0, Some(ServerMsg::Error { .. }))), "the other line goes on");
    let t = Instant::now();
    while a.0.send(Message::Text("1 {}".into())).await.is_ok() {
        assert!(t.elapsed() < Duration::from_secs(5), "let through");
    }
}

/// Who takes nothing more is cut off in the room where that is, and holds up nobody.
#[tokio::test]
async fn a_client_that_stops_reading_is_cut_off() {
    let url = start().await;
    let (mut a, mut b) = (Client::open(&url).await, Client::open(&url).await);
    b.send(0, &join("flood", "b")).await;
    let id = b.welcome().await.1;
    a.send(0, &join("flood", "a")).await;
    a.welcome().await;
    let payload = "x".repeat(60_000);
    let gone = async {
        loop {
            for _ in 0..5 {
                a.send(0, &ClientMsg::Signal { to: id, kind: "x".into(), payload: payload.clone() }).await;
            }
            while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(5), a.0.next()).await {
                if m.to_text().is_ok_and(|t| matches!(protocol::parse_server(t), Ok(ServerMsg::PeerLeft { .. }))) {
                    return;
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(3), gone).await.expect("not cut off");
}

/// A connection breaks while its lines have something to say: they end in silence. (Each panicked, as
/// it still said goodbye to a connection that had refused a message.)
#[tokio::test]
async fn a_break_amid_messages_is_no_panic() {
    static PANICS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        if p.location().is_some_and(|l| l.file().contains("unfold")) {
            PANICS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        before(p);
    }));
    let url = start().await;
    let mut a = Client::open(&url).await;
    a.send(0, &join("breaks", "a")).await;
    a.welcome().await;
    let payload = "x".repeat(20_000);
    for _ in 0..5 {
        let mut b = Client::open(&url).await;
        b.send(0, &join("breaks", "b")).await;
        let id = b.welcome().await.1;
        for _ in 0..10 {
            a.send(0, &ClientMsg::Signal { to: id, kind: "x".into(), payload: payload.clone() }).await;
        }
        drop(b);
        for _ in 0..10 {
            a.send(0, &ClientMsg::Signal { to: id, kind: "x".into(), payload: payload.clone() }).await;
        }
        // Its place goes, and with it what is still to be sent there.
        while !matches!(a.next().await, (0, Some(ServerMsg::PeerLeft { id: gone })) if gone == id) {}
    }
    assert_eq!(PANICS.load(std::sync::atomic::Ordering::SeqCst), 0);
}
