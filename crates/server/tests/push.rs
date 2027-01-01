//! `POST /push` takes notifications only from who is in a room, only to push services, and
//! answers a page of any address. No service is asked here: every case ends before that.

use futures_util::{SinkExt, StreamExt};
use protocol::{ClientMsg, ServerMsg};
use tokio_tungstenite::tungstenite::Message;

const GOOGLE: &str = "https://fcm.googleapis.com/fcm/send/x";

async fn post(base: &str, body: String) -> (u16, String, Option<String>) {
    let url = format!("http://{base}/push");
    tokio::task::spawn_blocking(move || {
        let config = ureq::Agent::config_builder().http_status_as_error(false).proxy(None).build();
        let mut r = ureq::Agent::from(config).post(&url).header("Content-Type", "text/plain").send(body).unwrap();
        let from = r.headers().get("access-control-allow-origin").map(|v| v.to_str().unwrap().to_string());
        (r.status().as_u16(), r.body_mut().read_to_string().unwrap(), from)
    })
    .await
    .unwrap()
}

fn ask(id: u64, token: &str, endpoint: &str, body: &str) -> String {
    format!("{{\"id\":{id},\"token\":\"{token}\",\"endpoint\":\"{endpoint}\",\"authorization\":\"vapid\",\"ttl\":60,\"body\":\"{body}\"}}")
}

/// Joins `room`: the place's id and token.
async fn place(ws: &mut (impl SinkExt<Message> + StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin), room: &str) -> (u64, String) {
    let join = ClientMsg::Join { room: room.into(), name: "a".into(), title: None, resume: None, pass: vec![], hidden: None, lock: None, back: None, tried: None };
    assert!(ws.send(Message::Text(join.to_json().into())).await.is_ok());
    loop {
        if let Some(Ok(Message::Text(t))) = ws.next().await {
            if let Ok(ServerMsg::Welcome { id, token, .. }) = protocol::parse_server(&t) {
                return (id, token.unwrap());
            }
        }
    }
}

#[tokio::test]
async fn only_members_only_to_push_services() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap().to_string();
    tokio::spawn(server::serve(listener, server::Server::new(server::Config::default())));
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{base}/ws")).await.unwrap();
    let (id, token) = place(&mut ws, "room-push").await;
    // A place in a room the apps make for themselves is not one.
    let (mut other, _) = tokio_tungstenite::connect_async(format!("ws://{base}/ws")).await.unwrap();
    let (service, its) = place(&mut other, "devices-GT7GSGEHZY96").await;
    assert_eq!(post(&base, ask(service, &its, GOOGLE, "zz")).await.0, 403);

    let (status, text, from) = post(&base, ask(id, "wrong", GOOGLE, "00")).await;
    assert_eq!((status, from.as_deref()), (403, Some("*")), "{text}");
    assert_eq!(post(&base, ask(id + 1, &token, GOOGLE, "00")).await.0, 403);
    for other in ["https://example.com/x", "http://fcm.googleapis.com/x", "https://127.0.0.1/x", "https://fcm.googleapis.com@example.com/x"] {
        let (status, text, _) = post(&base, ask(id, &token, other, "00")).await;
        assert_eq!(status, 400, "{other}");
        assert!(text.contains("not a push service"), "{other}: {text}");
    }
    let (status, text, _) = post(&base, ask(id, &token, GOOGLE, &"00".repeat(4097))).await;
    assert!(status == 400 && text.contains("bad body"), "{status} {text}");
    assert_eq!(post(&base, "x".repeat(20_000)).await.0, 413);
    assert_eq!(post(&base, "{}".into()).await.0, 400);
}
