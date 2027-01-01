//! Rooms anyone makes, against a real server on localhost: the code comes from the server, a made-up
//! one opens nothing, and one address takes only its share.

use futures_util::{SinkExt, StreamExt};
use protocol::{make, temp, ClientMsg, Resume, ServerMsg};
use server::open::{Open, HELD, HELD_LINES, MADE_PER_HOUR, TASK_BITS, WRONG_PER_MINUTE};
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

const CREATE: ClientMsg = ClientMsg::Create { answer: None, locked: false };

/// As the app makes one: the room and its maker's key, or why not.
async fn make(ws: &mut Ws, locked: bool) -> Result<(String, String), String> {
    let (task, bits) = match ask(ws, ClientMsg::Create { answer: None, locked }).await {
        ServerMsg::Task { task, bits } => (task, bits),
        other => return Err(error(other)),
    };
    match ask(ws, ClientMsg::Create { answer: make::solve(&task, bits), locked }).await {
        ServerMsg::Created { room, key } => Ok((room, key.unwrap())),
        other => Err(error(other)),
    }
}

fn join(room: &str) -> ClientMsg {
    join_with(room, None, None)
}

fn join_with(room: &str, lock: Option<String>, resume: Option<Resume>) -> ClientMsg {
    ClientMsg::Join { room: room.into(), name: "Ann".into(), title: None, resume, pass: vec![], hidden: None, lock, back: None, tried: None }
}

fn place(m: ServerMsg) -> Resume {
    match m {
        ServerMsg::Welcome { id, token, .. } => Resume { id, token: token.unwrap() },
        other => panic!("not in: {other:?}"),
    }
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
    let (room, _) = make(&mut a, false).await.unwrap();
    // The same connection goes in.
    assert!(matches!(ask(&mut a, join(&room)).await, ServerMsg::Welcome { .. }));
    let mut b = connect(&url, "198.51.100.2").await.unwrap();
    match ask(&mut b, join(&room)).await {
        ServerMsg::Welcome { peers, .. } => assert_eq!(peers.len(), 1),
        other => panic!("{other:?}"),
    }
    assert!(error(ask(&mut b, CREATE).await).contains("already joined"));
    // The server keeps no list of them: another one with the same secret opens it too.
    let mut c = connect(&start(true).await, "198.51.100.3").await.unwrap();
    assert!(matches!(ask(&mut c, join(&room)).await, ServerMsg::Welcome { .. }));
}

#[tokio::test]
async fn a_made_up_code_opens_nothing() {
    let url = start(true).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    let o = temp::decode_open(&key().make_open(false, 0)).unwrap();
    // (One in 32,768 is good by chance.)
    let near = (1..).map(|n| temp::encode_open(temp::Open { id: o.id ^ n, ..o })).find(|c| !key().check_open(c)).unwrap();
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
    assert_eq!(make(&mut ws, false).await.unwrap_err(), temp::OWNER_ONLY);
    assert_eq!(error(ask(&mut ws, join(&key().make_open(false, 0))).await), temp::INVALID, "of a time when they did");
}

#[tokio::test]
async fn a_server_for_any_room_gives_a_code_too() {
    let url = serve(server::Server::new(server::Config::default())).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    let ServerMsg::Created { room, .. } = ask(&mut ws, CREATE).await else { panic!("no room") };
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
    let ServerMsg::Task { bits: first, .. } = ask(&mut ws, CREATE).await else { panic!("no task") };
    for _ in 0..MADE_PER_HOUR - 1 {
        make(&mut ws, false).await.unwrap();
    }
    let ServerMsg::Task { bits: last, .. } = ask(&mut ws, CREATE).await else { panic!("no task") };
    assert_eq!((first, last), (TASK_BITS, TASK_BITS + 3), "each few rooms are harder");
    make(&mut ws, false).await.unwrap();
    let mut same_home = connect(&url, "2001:db8:1:2::ffff").await.unwrap();
    assert_eq!(make(&mut same_home, false).await.unwrap_err(), temp::WAIT);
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

/// The lines of `/ws?many=1` have a limit of their own, and take no place of a connection.
#[tokio::test]
async fn one_address_holds_so_many_lines() {
    let url = format!("{}?{}", start(true).await, protocol::many::ASK);
    let mut open = vec![];
    let mut lines = 0;
    'all: loop {
        let mut ws = connect(&url, "198.51.100.1").await.unwrap();
        for n in 1..=protocol::many::MAX_LINES as u32 {
            ws.send(Message::Text(protocol::many::write(n, &CREATE.to_json()).into())).await.unwrap();
            let refused = loop {
                let Some(Ok(m)) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("no answer in 5 s") else { panic!("closed") };
                let Message::Text(t) = m else { continue };
                match protocol::many::read(&t) {
                    Some((l, answer)) if l == n => break answer.is_none(),
                    _ => {}
                }
            };
            if refused {
                break 'all;
            }
            lines += 1;
        }
        open.push(ws);
    }
    assert_eq!(lines, HELD_LINES);
    assert!(open.len() < HELD);
    connect(&url, "198.51.100.1").await.expect("connections are counted apart");
}

/// What is put together by hand, sent again or answered on another connection makes no room.
#[tokio::test]
async fn a_room_takes_the_answer_to_its_own_task_once() {
    let url = start(true).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    let is_task = |m: ServerMsg| match m {
        ServerMsg::Task { task, bits } => (task, bits),
        other => panic!("not a task: {other:?}"),
    };
    let with = |answer| ClientMsg::Create { answer, locked: false };
    is_task(ask(&mut ws, with(Some(1))).await);
    let (task, bits) = is_task(ask(&mut ws, CREATE).await);
    let right = make::solve(&task, bits).unwrap();
    let mut other = connect(&url, "198.51.100.2").await.unwrap();
    is_task(ask(&mut other, CREATE).await);
    is_task(ask(&mut other, with(Some(right))).await);
    assert!(matches!(ask(&mut ws, with(Some(right))).await, ServerMsg::Created { .. }));
    is_task(ask(&mut ws, with(Some(right))).await);
    // A wrong answer takes the task with it: the right one is late.
    let (task, bits) = is_task(ask(&mut ws, CREATE).await);
    let right = make::solve(&task, bits).unwrap();
    is_task(ask(&mut ws, with(Some(right + 1))).await);
    is_task(ask(&mut ws, with(Some(right))).await);
}

#[tokio::test]
async fn another_sites_page_makes_no_room_and_comes_in_as_before() {
    let url = start(true).await;
    let page = |origin: &'static str| {
        let mut r = url.as_str().into_client_request().unwrap();
        r.headers_mut().insert("origin", origin.parse().unwrap());
        async { tokio_tungstenite::connect_async(r).await.unwrap().0 }
    };
    let mut theirs = page("https://example.org").await;
    assert_eq!(make(&mut theirs, false).await.unwrap_err(), temp::NOT_FROM_HERE);
    let mut ours = page("https://artemna.github.io").await;
    let (room, _) = make(&mut ours, false).await.unwrap();
    place(ask(&mut theirs, join(&room)).await);
}

#[tokio::test]
async fn a_password_lets_in_who_knows_it() {
    let url = start(true).await;
    let mut ann = connect(&url, "198.51.100.1").await.unwrap();
    let (room, key) = make(&mut ann, true).await.unwrap();
    // Shut until there is a password, and only the maker sets it.
    assert_eq!(error(ask(&mut ann, join(&room)).await), temp::NO_PASSWORD);
    let (one, two) = (make::lock(&room, "first password"), make::lock(&room, "second password"));
    let set = |key: &str, lock: Option<&String>| ClientMsg::Lock { room: room.clone(), key: key.into(), lock: lock.cloned() };
    let (_, others) = make(&mut ann, true).await.unwrap();
    assert_eq!(error(ask(&mut ann, set(&others, Some(&one))).await), temp::NOT_YOURS);
    assert_eq!(ask(&mut ann, set(&key, Some(&one))).await, ServerMsg::Locked { room: room.clone(), locked: true });
    let at = place(ask(&mut ann, join_with(&room, Some(one.clone()), None)).await);

    let mut bob = connect(&url, "198.51.100.2").await.unwrap();
    assert_eq!(error(ask(&mut bob, join(&room)).await), temp::LOCKED);
    assert_eq!(error(ask(&mut bob, join_with(&room, Some(two.clone()), None)).await), temp::WRONG_PASSWORD);
    // Who takes a place back that is not theirs is asked too.
    let made_up = Resume { id: at.id, token: "0".repeat(32) };
    assert_eq!(error(ask(&mut bob, join_with(&room, None, Some(made_up))).await), temp::LOCKED);
    place(ask(&mut bob, join_with(&room, Some(one.clone()), None)).await);

    // Changed from inside the room: a broken connection comes back, a newcomer needs the new one.
    // (Ann hears of Bob first.)
    assert!(matches!(ask(&mut ann, set(&key, Some(&two))).await, ServerMsg::PeerJoined { .. }));
    assert_eq!(hear(&mut ann).await, ServerMsg::Locked { room: room.clone(), locked: true });
    drop(ann);
    let mut ann = connect(&url, "198.51.100.1").await.unwrap();
    assert_eq!(place(ask(&mut ann, join_with(&room, None, Some(at.clone()))).await).id, at.id);
    let mut eve = connect(&url, "198.51.100.3").await.unwrap();
    assert_eq!(error(ask(&mut eve, join_with(&room, Some(one), None)).await), temp::WRONG_PASSWORD);
    // Taken off.
    assert_eq!(ask(&mut ann, set(&key, None)).await, ServerMsg::Locked { room: room.clone(), locked: false });
    place(ask(&mut eve, join(&room)).await);
}

async fn hear(ws: &mut Ws) -> ServerMsg {
    loop {
        if let Message::Text(t) = tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("nothing in 5 s").unwrap().unwrap() {
            return protocol::parse_server(&t).unwrap();
        }
    }
}

#[tokio::test]
async fn passwords_are_guessed_ten_times_a_minute() {
    let url = start(true).await;
    let mut ann = connect(&url, "198.51.100.1").await.unwrap();
    let (room, key) = make(&mut ann, true).await.unwrap();
    let right = make::lock(&room, "right password");
    ask(&mut ann, ClientMsg::Lock { room: room.clone(), key, lock: Some(right.clone()) }).await;
    let mut eve = connect(&url, "198.51.100.2").await.unwrap();
    // One who gives none (an older app, or one that does not know yet) is not guessing.
    for _ in 0..WRONG_PER_MINUTE {
        assert_eq!(error(ask(&mut eve, join(&room)).await), temp::LOCKED);
    }
    for _ in 0..10 {
        assert_eq!(error(ask(&mut eve, join_with(&room, Some("0".repeat(64)), None)).await), temp::WRONG_PASSWORD);
    }
    assert_eq!(error(ask(&mut eve, join_with(&room, Some(right.clone()), None)).await), temp::WAIT);
    place(ask(&mut ann, join_with(&room, Some(right), None)).await);
}

/// A slow phone gets longer than one that asks for nothing.
#[tokio::test]
async fn who_makes_a_room_is_waited_for() {
    let url = start(true).await;
    let mut ws = connect(&url, "198.51.100.1").await.unwrap();
    let ServerMsg::Task { task, bits } = ask(&mut ws, CREATE).await else { panic!("no task") };
    let until = tokio::time::Instant::now() + server::JOIN_WITHIN + Duration::from_secs(1);
    while let Ok(m) = tokio::time::timeout_at(until, ws.next()).await {
        assert!(matches!(m, Some(Ok(Message::Ping(_)))), "{m:?}");
    }
    assert!(matches!(ask(&mut ws, ClientMsg::Create { answer: make::solve(&task, bits), locked: false }).await, ServerMsg::Created { .. }));
}

/// Who was in a room as its server died comes into the same place on the next one with no password,
/// unless it was changed since.
#[tokio::test]
async fn a_place_outlives_the_server_but_not_a_changed_password() {
    let (first, next) = (start(true).await, start(true).await);
    let mut maker = connect(&first, "198.51.100.1").await.unwrap();
    let (room, key) = make(&mut maker, true).await.unwrap();
    let lock = make::lock(&room, "a password");
    let set = |lock: &str| ClientMsg::Lock { room: room.clone(), key: key.clone(), lock: Some(lock.into()) };
    // As both know it, from before Ann came.
    let mut there = connect(&next, "198.51.100.1").await.unwrap();
    for ws in [&mut maker, &mut there] {
        assert!(matches!(ask(ws, set(&lock)).await, ServerMsg::Locked { locked: true, .. }));
    }
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let mut ann = connect(&first, "198.51.100.2").await.unwrap();
    let hers = place(ask(&mut ann, join_with(&room, Some(lock.clone()), None)).await);
    let back = |room: &str, place: &Resume, only| match join_with(room, None, Some(place.clone())) {
        ClientMsg::Join { room, name, title, resume, pass, hidden, lock, .. } => ClientMsg::Join { room, name, title, resume, pass, hidden, lock, back: Some(protocol::Back { only, ..Default::default() }), tried: None },
        _ => unreachable!(),
    };

    let mut ws = connect(&next, "198.51.100.3").await.unwrap();
    let forged = Resume { id: hers.id + 1, ..hers.clone() };
    for only in [false, true] {
        assert_eq!(error(ask(&mut ws, back(&room, &forged, only)).await), temp::LOCKED, "another place");
    }
    let (other, key) = make(&mut connect(&next, "198.51.100.4").await.unwrap(), true).await.unwrap();
    assert!(matches!(ask(&mut ws, ClientMsg::Lock { room: other.clone(), key, lock: Some(lock.clone()) }).await, ServerMsg::Locked { .. }));
    assert_eq!(error(ask(&mut ws, back(&other, &hers, false)).await), temp::LOCKED, "another room");
    match ask(&mut ws, back(&room, &hers, true)).await {
        ServerMsg::Welcome { id, restored: true, .. } => assert_eq!(id, hers.id),
        other => panic!("not back: {other:?}"),
    }

    // The same on a server where it was changed after Ann came in.
    let changed = start(true).await;
    let mut ws = connect(&changed, "198.51.100.1").await.unwrap();
    ask(&mut ws, set(&make::lock(&room, "another password"))).await;
    for only in [false, true] {
        assert_eq!(error(ask(&mut ws, back(&room, &hers, only)).await), temp::LOCKED);
    }
}
