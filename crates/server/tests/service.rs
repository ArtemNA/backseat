//! The rooms the apps make for themselves (`protocol::service`) against a real server on
//! localhost, also one that opens only its owner's rooms.

use futures_util::{SinkExt, StreamExt};
use protocol::{service, temp, ClientMsg, ServerMsg};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const LISTED: &str = "TWTGM4VCTHR7";
const HANDOVER: &str = "handover-GT7GSGEHZY96";
const DEVICES: &str = "devices-GT7GSGEHZY96";

fn key() -> server::TempKey {
    server::TempKey::new(b"test-secret-only-for-these-tests").unwrap()
}

/// A server; `owner_only`: it opens `LISTED` and signed codes.
async fn start(owner_only: bool) -> String {
    start_with(owner_only, server::Config::default().handover).await
}

async fn start_with(owner_only: bool, handover: Duration) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = server::Config { resume_grace: Duration::ZERO, handover, ..server::Config::default() };
    let s = server::Server::with_rooms(cfg, Some(key()), owner_only.then(|| [LISTED.to_string()].into()));
    tokio::spawn(server::serve(listener, s));
    format!("ws://{addr}/ws")
}

async fn next(ws: &mut Ws) -> Option<ServerMsg> {
    loop {
        match tokio::time::timeout(Duration::from_secs(2), ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return Some(protocol::parse_server(&t).unwrap()),
            Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) | Err(_) => return None,
            Ok(Some(Ok(_))) => continue,
        }
    }
}

async fn say(ws: &mut Ws, m: ClientMsg) {
    ws.send(Message::Text(m.to_json().into())).await.unwrap();
}

/// The place's id, or why there is none.
async fn join(url: &str, room: &str, pass: &[&str]) -> (Ws, Result<u64, String>) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let pass = pass.iter().map(|p| p.to_string()).collect();
    say(&mut ws, ClientMsg::Join { room: room.into(), name: "a".into(), title: Some("Mine".into()), resume: None, pass, hidden: None, lock: None, back: None, tried: None }).await;
    let r = match next(&mut ws).await {
        Some(ServerMsg::Welcome { id, title, .. }) => {
            assert_eq!(title, None, "no name to show for such a room");
            Ok(id)
        }
        Some(ServerMsg::Error { message }) => Err(message),
        other => panic!("unexpected {other:?}"),
    };
    (ws, r)
}

fn refused() -> Result<u64, String> {
    Err(temp::OWNER_ONLY.into())
}

#[tokio::test]
async fn a_stranger_opens_none_on_an_owners_server() {
    let url = start(true).await;
    let ended = key().make(temp::now() - 5);
    let forged = temp::encode(temp::Parts { nonce: 1, ends: temp::FOREVER, mac: 5 });
    for room in [HANDOVER, DEVICES] {
        for pass in [&[][..], &["TWTGM4VCTHR8"], &[HANDOVER, DEVICES], &[&ended], &[&forged]] {
            assert_eq!(join(&url, room, pass).await.1, refused(), "{room} {pass:?}");
        }
    }
    // Not even by a name that only looks like one, with a good code.
    for room in ["devices-GT7GSGEHZY9", "devices-gt7gsgehzy96", "party-GT7GSGEHZY96"] {
        assert_eq!(join(&url, room, &[LISTED]).await.1, refused(), "{room}");
    }
}

#[tokio::test]
async fn who_has_a_room_there_adds_a_phone() {
    let url = start(true).await;
    let lasting = key().make(temp::FOREVER);
    let (pc, there) = join(&url, HANDOVER, &["TWTGM4VCTHR8", &lasting]).await;
    assert!(there.is_ok(), "{there:?}");
    // The phone has the QR code only.
    let (phone, came) = join(&url, HANDOVER, &[]).await;
    assert!(came.is_ok(), "{came:?}");
    // To nobody it does not come, and the devices' room is not for who only read a code.
    assert_eq!(join(&url, "handover-5EKP0X62F4ET", &[]).await.1, refused());
    let (_one, one) = join(&url, DEVICES, &[LISTED]).await;
    assert!(one.is_ok(), "{one:?}");
    assert_eq!(join(&url, DEVICES, &[]).await.1, refused());
    // Both gone: the code opens nothing any more.
    drop((pc, phone));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(join(&url, HANDOVER, &[]).await.1, refused());
}

#[tokio::test]
async fn they_are_small() {
    for owner_only in [true, false] {
        let url = start(owner_only).await;
        for (room, kind) in [(HANDOVER, service::Kind::Handover), (DEVICES, service::Kind::Devices)] {
            let mut inside = vec![];
            for _ in 0..kind.max_members() {
                let (ws, r) = join(&url, room, &[LISTED]).await;
                assert!(r.is_ok(), "{room} {r:?}");
                inside.push(ws);
            }
            assert_eq!(join(&url, room, &[LISTED]).await.1, Err("room is full".into()), "{room}");
        }
    }
}

#[tokio::test]
async fn only_what_makes_a_link_goes_there() {
    let url = start(false).await;
    let (mut a, _) = join(&url, DEVICES, &[]).await;
    let (mut b, id) = join(&url, DEVICES, &[]).await;
    let id = id.unwrap();
    assert!(matches!(next(&mut a).await, Some(ServerMsg::PeerJoined { .. })));
    let signal = |n: usize| ClientMsg::Signal { to: id, kind: "offer".into(), payload: "x".repeat(n) };
    say(&mut a, signal(service::MAX_PAYLOAD_LEN)).await;
    assert!(matches!(next(&mut b).await, Some(ServerMsg::Signal { .. })));
    for m in [signal(service::MAX_PAYLOAD_LEN + 1), ClientMsg::SetStreaming { streaming: true, about: None }, ClientMsg::Subscribe { streamer: id, quality: None }] {
        say(&mut a, m).await;
        let answer = next(&mut a).await;
        assert!(matches!(&answer, Some(ServerMsg::Error { message }) if message == "payload too large" || message == "no streams in this room"), "{answer:?}");
    }
    // A flood: cut off, well before an ordinary room's limit.
    for _ in 0..service::MAX_MSGS_PER_SEC * 2 + 10 {
        if a.send(Message::Text(signal(1).to_json().into())).await.is_err() {
            break;
        }
    }
    assert_eq!(next(&mut a).await, None, "the connection closed");
}

#[tokio::test]
async fn a_handover_ends_and_the_devices_room_does_not() {
    let url = start_with(true, Duration::from_secs(1)).await;
    let (mut pc, _) = join(&url, HANDOVER, &[LISTED]).await;
    let (mut device, _) = join(&url, DEVICES, &[LISTED]).await;
    assert_eq!(next(&mut pc).await, Some(ServerMsg::Error { message: temp::ENDED.into() }));
    assert_eq!(next(&mut pc).await, None, "closed");
    assert_eq!(join(&url, HANDOVER, &[]).await.1, refused());
    // Past the end it would have had.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    say(&mut device, ClientMsg::SetStreaming { streaming: true, about: None }).await;
    assert_eq!(next(&mut device).await, Some(ServerMsg::Error { message: "no streams in this room".into() }), "still there");
}
