//! Temporary rooms against a real server on localhost: a signed code joins, a forged or
//! expired one does not, and at the end everyone in the room is told and dropped.

use futures_util::{SinkExt, StreamExt};
use protocol::{temp, ClientMsg, ServerMsg};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const SECRET: &[u8] = b"test-secret-only-for-these-tests";

fn key() -> server::TempKey {
    server::TempKey::new(SECRET).unwrap()
}

async fn start(key: Option<server::TempKey>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cfg = server::Config { resume_grace: Duration::from_secs(5), ..server::Config::default() };
    tokio::spawn(server::serve(listener, server::Server::with_temp(cfg, key)));
    format!("ws://{addr}/ws")
}

/// What the server says to a join: Ok(welcome id, resume token) or Err(error text).
async fn join(url: &str, room: &str, name: &str, resume: Option<protocol::Resume>) -> (Ws, Result<(u64, String), String>) {
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let m = ClientMsg::Join { room: room.into(), name: name.into(), title: None, resume, pass: vec![], hidden: None, lock: None, back: None, tried: None };
    ws.send(Message::Text(m.to_json().into())).await.unwrap();
    let r = match next(&mut ws, Duration::from_secs(2)).await {
        Some(ServerMsg::Welcome { id, token, .. }) => Ok((id, token.unwrap())),
        Some(ServerMsg::Error { message }) => Err(message),
        other => panic!("unexpected {other:?}"),
    };
    (ws, r)
}

/// Next server message within `wait`; None when the connection closed or nothing came.
async fn next(ws: &mut Ws, wait: Duration) -> Option<ServerMsg> {
    let until = tokio::time::Instant::now() + wait;
    loop {
        match tokio::time::timeout_at(until, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => return Some(protocol::parse_server(&t).unwrap()),
            Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) | Err(_) => return None,
            Ok(Some(Ok(_))) => continue,
        }
    }
}

/// Reads until the connection closes or `wait` passes; returns the messages and whether
/// it closed.
async fn drain(ws: &mut Ws, wait: Duration) -> (Vec<ServerMsg>, bool) {
    let until = tokio::time::Instant::now() + wait;
    let mut got = vec![];
    loop {
        match tokio::time::timeout_at(until, ws.next()).await {
            Ok(Some(Ok(Message::Text(t)))) => got.push(protocol::parse_server(&t).unwrap()),
            Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => return (got, true),
            Ok(Some(Ok(_))) => {}
            Err(_) => return (got, false),
        }
        let _ = ws.send(Message::Text(ClientMsg::Alive.to_json().into())).await;
    }
}

#[tokio::test]
async fn valid_code_joins_and_others_see_each_other() {
    let url = start(Some(key())).await;
    let code = key().make(temp::now() + 3600);
    let (_a, ra) = join(&url, &code, "Ann", None).await;
    let (_b, rb) = join(&url, &code, "Bob", None).await;
    assert!(ra.is_ok() && rb.is_ok(), "{ra:?} {rb:?}");
}

#[tokio::test]
async fn forged_code_is_refused() {
    let url = start(Some(key())).await;
    let real = temp::decode(&key().make(temp::now() + 3600)).unwrap();
    // A longer life with the old signature, and a code made with another secret.
    let longer = temp::encode(temp::Parts { ends: real.ends + 86400, ..real });
    let other = server::TempKey::new(b"somebody-elses-secret-123").unwrap().make(temp::now() + 3600);
    for code in [longer, other] {
        let (_ws, r) = join(&url, &code, "Eve", None).await;
        assert_eq!(r, Err(temp::INVALID.to_string()), "{code}");
    }
}

#[tokio::test]
async fn expired_code_is_refused() {
    let url = start(Some(key())).await;
    let code = key().make(temp::now() - 1);
    let (mut ws, r) = join(&url, &code, "Late", None).await;
    assert_eq!(r, Err(temp::ENDED.to_string()));
    // And the connection closes after it.
    assert!(drain(&mut ws, Duration::from_secs(3)).await.1, "connection stayed open");
}

#[tokio::test]
async fn without_a_secret_temp_codes_are_refused_and_others_work() {
    let url = start(None).await;
    let code = key().make(temp::now() + 3600);
    let (_ws, r) = join(&url, &code, "Ann", None).await;
    assert_eq!(r, Err(temp::OFF.to_string()));
    let (_ws2, r2) = join(&url, "8TJB5QCWEATF", "Ann", None).await;
    assert!(r2.is_ok());
}

#[tokio::test]
async fn everyone_is_dropped_at_the_end_with_no_resume() {
    let url = start(Some(key())).await;
    let code = key().make(temp::now() + 3);
    let started = Instant::now();
    let (mut a, ra) = join(&url, &code, "Ann", None).await;
    let (mut b, rb) = join(&url, &code, "Bob", None).await;
    let (ida, tokena) = ra.unwrap();
    rb.unwrap();
    // A room with another code is left alone.
    let (mut c, rc) = join(&url, "8TJB5QCWEATF", "Cat", None).await;
    rc.unwrap();
    for ws in [&mut a, &mut b] {
        let (got, closed) = drain(ws, Duration::from_secs(6)).await;
        assert!(got.iter().any(|m| matches!(m, ServerMsg::Error { message } if message == temp::ENDED)), "not told: {got:?}");
        assert!(closed, "still connected after the end");
    }
    let took = started.elapsed();
    assert!(took < Duration::from_secs(5), "ended after {took:?}");
    // Taking the place back, or a new join, is refused.
    let (_r, back) = join(&url, &code, "Ann", Some(protocol::Resume { id: ida, token: tokena })).await;
    assert_eq!(back, Err(temp::ENDED.to_string()));
    let (_n, new) = join(&url, &code, "New", None).await;
    assert_eq!(new, Err(temp::ENDED.to_string()));
    // The ordinary room's member is still there.
    let (got, closed) = drain(&mut c, Duration::from_millis(500)).await;
    assert!(!closed, "the other room's member was dropped: {got:?}");
    let _ = next(&mut c, Duration::from_millis(10)).await;
}

#[tokio::test]
async fn invite_page_for_temp_codes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(server::serve(listener, server::Server::with_temp(server::Config::default(), Some(key()))));
    let code = key().make(temp::now() + 3600);
    let get = |path: String| async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    let shown = code.as_bytes().chunks(4).map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("-");
    let page = get(format!("/t/{shown}?title=%3Cb%3EFriday")).await;
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains(&format!("backseat://join/{code}?title=%3Cb%3EFriday")));
    assert!(page.contains("&lt;b&gt;Friday") && !page.contains("<b>Friday"));
    let forged = temp::encode(temp::Parts { ends: temp::now() + 99999, ..temp::decode(&code).unwrap() });
    assert!(get(format!("/t/{forged}")).await.starts_with("HTTP/1.1 404"));
}

/// An ordinary room's invite carries a name too (`/j/CODE?title=...`), for a room nobody is in
/// yet (a public test room in the README, say).
#[tokio::test]
async fn invite_page_carries_a_title() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(server::serve(listener, server::Server::with_temp(server::Config::default(), Some(key()))));
    let get = |path: String| async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    let page = get("/j/TWTG-M4VC-THR7?title=Backseat%20testing".into()).await;
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("backseat://join/TWTGM4VCTHR7?title=Backseat%20testing"), "{page}");
    assert!(page.contains("Backseat testing"));
    // The manual way pastes the page's own link (it names the server), not the code alone.
    assert!(page.contains("paste this link") && page.contains("$(\"link\").value=location.href"), "{page}");
    // Without one: as before.
    let plain = get("/j/TWTG-M4VC-THR7".into()).await;
    assert!(plain.contains("backseat://join/TWTGM4VCTHR7?server=") || plain.contains("backseat://join/TWTGM4VCTHR7\""), "{plain}");
}

/// A public server's owner-only rooms (STREAMER_OWNER_ROOMS): an invented code is refused,
/// a listed room and a lasting signed code (`maketemp --forever`) open, the lasting one never
/// ends, and temporary rooms work as before.
#[tokio::test]
async fn owner_only_rooms() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let allow: std::collections::HashSet<String> = ["TWTGM4VCTHR7".to_string()].into_iter().collect();
    tokio::spawn(server::serve(listener, server::Server::with_rooms(server::Config::default(), Some(key()), Some(allow))));
    let url = format!("ws://{addr}/ws");
    // A code made up (two characters changed from the listed one): refused.
    let (_a, made_up) = join(&url, "TWTGM4VCTH54", "Ann", None).await;
    assert_eq!(made_up, Err(temp::OWNER_ONLY.to_string()));
    let (_b, listed) = join(&url, "TWTGM4VCTHR7", "Bob", None).await;
    assert!(listed.is_ok(), "{listed:?}");
    // A lasting room made by the owner.
    let lasting = key().make(temp::FOREVER);
    assert_eq!(temp::ends(&lasting), None, "a lasting room has no end");
    let (_c, joined) = join(&url, &lasting, "Cid", None).await;
    assert!(joined.is_ok(), "{joined:?}");
    // A forged lasting one: refused.
    let forged = temp::encode(temp::Parts { mac: temp::decode(&lasting).unwrap().mac ^ 1, ..temp::decode(&lasting).unwrap() });
    let (_d, bad) = join(&url, &forged, "Dan", None).await;
    assert_eq!(bad, Err(temp::INVALID.to_string()));
    // A temporary room still works.
    let (_e, tmp) = join(&url, &key().make(temp::now() + 600), "Eve", None).await;
    assert!(tmp.is_ok(), "{tmp:?}");
    // Its invite page: /j/ with the lasting code.
    let shown = lasting.as_bytes().chunks(4).map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("-");
    let get = |path: String| async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut page = String::new();
        s.read_to_string(&mut page).await.unwrap();
        page
    };
    let page = get(format!("/j/{shown}")).await;
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    // A listed room's page shows; a made-up code's (one character changed) is no invite.
    let page = get("/j/TWTG-M4VC-THR7?title=Backseat%20testing".into()).await;
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    let page = get("/j/TWTG-M4VC-THR0?title=Backseat%20testing".into()).await;
    assert!(page.starts_with("HTTP/1.1 404"), "{page}");
}

/// The default (one's own server): any room opens.
#[tokio::test]
async fn any_room_by_default() {
    let url = start(Some(key())).await;
    let (_a, made_up) = join(&url, "TWTGM4VCTH54", "Ann", None).await;
    assert!(made_up.is_ok(), "{made_up:?}");
}

/// Behind https the page has the same invite for a phone: a QR code, and the web app's link with it.
#[tokio::test]
async fn invite_page_for_phones() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(server::serve(listener, server::Server::with_temp(server::Config::default(), Some(key()))));
    let get = |path: String, proto: &'static str| async move {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: example.org\r\nX-Forwarded-Proto: {proto}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    };
    // As the web app reads it: the whole link, encoded once more.
    let web = |link: &str| format!("var ua=navigator.userAgent,web=\"https://artemna.github.io/backseat/#join={}\"", server::percent_encode(link));
    let page = get("/j/twtgm4vcthr7?title=%D0%86%D0%B3%D1%80%D0%B8%22%3Cb%3E".into(), "https").await;
    assert!(page.contains("function qrSvg(") && page.contains(&web("https://example.org/j/TWTG-M4VC-THR7?title=%D0%86%D0%B3%D1%80%D0%B8%22%3Cb%3E")), "{page}");
    assert!(page.contains("backseat://join/TWTGM4VCTHR7?title=%D0%86%D0%B3%D1%80%D0%B8%22%3Cb%3E&server=wss%3A%2F%2Fexample.org%2Fws"), "{page}");
    let code = key().make(temp::now() + 3600);
    let shown = code.as_bytes().chunks(4).map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("-");
    let page = get(format!("/t/{code}"), "https").await;
    assert!(page.contains(&web(&format!("https://example.org/t/{shown}"))), "{page}");
    // The web app cannot ask a server without https; a room that has ended invites nobody.
    let ended = key().make(temp::now() - 60);
    for page in [get("/j/TWTGM4VCTHR7".into(), "http").await, get(format!("/t/{ended}"), "https").await] {
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("web=\"\""), "{page}");
    }
}

/// The pages link to the code of the server that gave them, as its license asks.
#[tokio::test]
async fn pages_link_to_the_source_code() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    for (own, link) in [(None, "href=\"https://github.com/ArtemNA/backseat\""), (Some("https://example.com/a?b=1&c=\"2"), "href=\"https://example.com/a?b=1&amp;c=&quot;2\"")] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = server::Server::with_temp(server::Config::default(), Some(key()));
        assert!(server.set_source("javascript:alert(1)").is_err());
        if let Some(own) = own {
            server.set_source(own).unwrap();
        }
        tokio::spawn(server::serve(listener, server));
        for path in ["/j/TWTG-M4VC-THR7".to_string(), format!("/t/{}", key().make(temp::now() + 3600))] {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            let mut page = String::new();
            s.read_to_string(&mut page).await.unwrap();
            assert!(page.contains(link), "{page}");
        }
    }
}
