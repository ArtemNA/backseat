//! Rooms anyone makes, against a real server on localhost: the code comes from the server, a made-up
//! one opens nothing, and one address takes only its share.

use futures_util::{SinkExt, StreamExt};
use protocol::{temp, ClientMsg, ServerMsg};
use server::open::{Open, HELD, MADE_PER_HOUR, WRONG_PER_MINUTE};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const HEADER: &str = "x-test-address";
const LISTED: &str = "8TJB5QCWEATF";

fn key() -> server::TempKey {
    server::TempKey::new(b"test-secret-only-for-these-tests").unwrap()
}

async fn serve(server: Arc<server::Server>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(server::serve(listener, server));
    format!("ws://{addr}/ws")
}

/// Its owner's rooms, and with `open` those anyone makes.
async fn start(open: bool) -> String {
    let server = server::Server::with_rooms(server::Config::default(), Some(key()), Some(HashSet::from([LISTED.to_string()])));
    if open {
        server.set_open(Open::new(Some(HEADER)).unwrap());
    }
    serve(server).await
}

async fn connect(url: &str, from: &str) -> Result<Ws, Error> {
    let mut r = url.into_client_request().unwrap();
    r.headers_mut().insert(HEADER, from.parse().unwrap());
    tokio_tungstenite::connect_async(r).await.map(|(ws, _)| ws)
}

async fn ask(ws: &mut Ws, message: ClientMsg) -> ServerMsg {
    ws.send(Message::Text(message.to_json().into())).await.unwrap();
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("no answer in 5 s") {
            Some(Ok(Message::Text(t))) => return protocol::parse_server(&t).unwrap(),
            Some(Ok(_)) => {}
            other => panic!("closed: {other:?}"),
        }
    }
}

fn join(room: &str) -> ClientMsg {
    ClientMsg::Join { room: room.into(), name: "Ann".into(), title: None, resume: None, pass: vec![], hidden: None }
}

fn error(m: ServerMsg) -> String {
    match m {
        ServerMsg::Error { message } => message,
        other => panic!("not an error: {other:?}"),
    }
}

#[tokio::test]
async fn anyone_makes_a_room_and_friends_come_by_its_code() {
    let url = start(true).await;
    let mut a = connect(&url, "198.51.100.1").await.unwrap();
    let ServerMsg::Created { room } = ask(&mut a, ClientMsg::Create).await else { panic!("no room") };
    // The same connection goes in.
    assert!(matches!(ask(&mut a, join(&room)).await, ServerMsg::Welcome { .. }));
    let mut b = connect(&url, "198.51.100.2").await.unwrap();
    match ask(&mut b, join(&room)).await {
        ServerMsg::Welcome { peers, .. } => assert_eq!(peers.len(), 1),
        other => panic!("{other:?}"),
    }
    assert!(error(ask(&mut b, ClientMsg::Create).await).contains("already joined"));
    // The server keeps no list of them: another one with the same secret opens it too.
    let mut c = connect(&start(true).await, "198.51.100.3").await.unwrap();
    assert!(matches!(ask(&mut c, join(&room)).await, ServerMsg::Welcome { .. }));
}

#[tokio::test]
async fn a_made_up_code_opens_nothing() {
    let url = start(true).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    let o = temp::decode_open(&key().make_open()).unwrap();
    let near = temp::encode_open(temp::Open { id: o.id ^ 1, ..o });
    assert_eq!(error(ask(&mut ws, join(&near)).await), temp::INVALID);
    assert_eq!(error(ask(&mut ws, join("K7Q29XMB4TQ1")).await), temp::OWNER_ONLY, "a code an app made by itself");
    assert_eq!(error(ask(&mut ws, join("a room's name")).await), temp::OWNER_ONLY);
    // The owner's go on.
    assert!(matches!(ask(&mut ws, join(LISTED)).await, ServerMsg::Welcome { .. }));
}

#[tokio::test]
async fn where_only_the_owner_makes_rooms_nobody_else_does() {
    let url = start(false).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    assert_eq!(error(ask(&mut ws, ClientMsg::Create).await), temp::OWNER_ONLY);
    assert_eq!(error(ask(&mut ws, join(&key().make_open())).await), temp::INVALID, "of a time when they did");
}

#[tokio::test]
async fn a_server_for_any_room_gives_a_code_too() {
    let url = serve(server::Server::new(server::Config::default())).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    let ServerMsg::Created { room } = ask(&mut ws, ClientMsg::Create).await else { panic!("no room") };
    assert!(room.len() == 12 && room.bytes().all(|c| temp::ABC.contains(&c)), "{room}");
    assert!(matches!(ask(&mut ws, join(&room)).await, ServerMsg::Welcome { .. }));
}

#[tokio::test]
async fn guessing_is_stopped_for_a_while_and_only_who_guesses() {
    let url = start(true).await;
    let mut eve = connect(&url, "198.51.100.1").await.unwrap();
    for _ in 0..WRONG_PER_MINUTE {
        assert_eq!(error(ask(&mut eve, join("K7Q29XMB4TQ1")).await), temp::OWNER_ONLY);
    }
    // Also a right one, or the answer would tell; and on a new connection.
    let mut again = connect(&url, "198.51.100.1").await.unwrap();
    assert_eq!(error(ask(&mut again, join(LISTED)).await), temp::WAIT);
    let mut ann = connect(&url, "198.51.100.2").await.unwrap();
    assert!(matches!(ask(&mut ann, join(LISTED)).await, ServerMsg::Welcome { .. }));
}

#[tokio::test]
async fn one_address_makes_so_many_rooms() {
    let url = start(true).await;
    let mut ws = connect(&url, "2001:db8:1:2::1").await.unwrap();
    for _ in 0..MADE_PER_HOUR {
        assert!(matches!(ask(&mut ws, ClientMsg::Create).await, ServerMsg::Created { .. }));
    }
    let mut same_home = connect(&url, "2001:db8:1:2::ffff").await.unwrap();
    assert_eq!(error(ask(&mut same_home, ClientMsg::Create).await), temp::WAIT);
}

#[tokio::test]
async fn one_address_holds_so_many_connections() {
    let url = start(true).await;
    let mut held = vec![];
    for _ in 0..HELD {
        held.push(connect(&url, "198.51.100.1").await.unwrap());
    }
    match connect(&url, "198.51.100.1").await {
        Err(Error::Http(r)) => assert_eq!(r.status().as_u16(), 429),
        other => panic!("let in: {:?}", other.map(|_| ())),
    }
    connect(&url, "198.51.100.2").await.expect("others are not held up");
    // A closed one makes room.
    held.pop().unwrap().close(None).await.unwrap();
    for _ in 0..50 {
        if connect(&url, "198.51.100.1").await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("still no place 5 s after one closed");
}

/// The lines of `/ws?many=1` count as the connections they stand for.
#[tokio::test]
async fn lines_count_as_connections() {
    let url = format!("{}?{}", start(true).await, protocol::many::ASK);
    let mut open = vec![];
    let mut lines = 0;
    // Each: one for itself and as many lines as it may have, until an address has its share.
    'all: loop {
        let mut ws = match connect(&url, "198.51.100.1").await {
            Ok(ws) => ws,
            Err(_) => break,
        };
        for n in 1..=protocol::many::MAX_LINES as u32 {
            ws.send(Message::Text(protocol::many::write(n, &ClientMsg::Create.to_json()).into())).await.unwrap();
            loop {
                let Some(Ok(m)) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("no answer in 5 s") else { panic!("closed") };
                let Message::Text(t) = m else { continue };
                match protocol::many::read(&t) {
                    Some((l, Some(_))) if l == n => break,
                    Some((l, None)) if l == n => break 'all,
                    _ => {}
                }
            }
            lines += 1;
        }
        open.push(ws);
    }
    // (The last connection is `ws` of the loop, gone by now.)
    assert_eq!(open.len() + 1 + lines, HELD);
}
