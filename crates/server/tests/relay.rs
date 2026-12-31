//! The relay's logins and rules, against a real server on localhost and a stand-in for the
//! provider (no request leaves this machine).

use axum::extract::{Path, State};
use axum::routing::post;
use futures_util::{SinkExt, StreamExt};
use protocol::relay::{Level, NOT_HERE, UNAVAILABLE};
use protocol::{ClientMsg, Resume, ServerMsg};
use server::turn;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
struct Fake {
    /// Percent of the month used; None: the usage query is refused.
    used: Option<u64>,
    made: u32,
    /// How long each login was asked to last, seconds.
    ttls: Vec<u64>,
    checked: bool,
    down: bool,
    /// The keys are not taken: 401, and an error that repeats the account's id.
    strange: bool,
    /// Logins cannot be taken back.
    keeps: bool,
    revoked: Vec<String>,
    /// Bodies of the usage queries.
    asked: Vec<String>,
}
type Shared = Arc<Mutex<Fake>>;

async fn provider() -> (String, Shared) {
    let f: Shared = Arc::new(Mutex::new(Fake { used: Some(0), ..Fake::default() }));
    let app = axum::Router::new()
        .route(
            "/v1/turn/keys/{key}/credentials/generate-ice-servers",
            post(|State(f): State<Shared>, h: axum::http::HeaderMap, Path(key): Path<String>, body: String| async move {
                assert_eq!((key.as_str(), h["authorization"].to_str().unwrap()), ("key-1", "Bearer key-token"));
                let mut f = f.lock().unwrap();
                if f.down {
                    return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, String::new());
                }
                if f.strange {
                    return (axum::http::StatusCode::UNAUTHORIZED, "key-1 key-token".into());
                }
                // The check of the key at the server's start: a login for nobody.
                if body == r#"{"ttl":60}"# {
                    f.checked = true;
                    return (axum::http::StatusCode::CREATED, r#"{"iceServers":[{"urls":["turn:t:3478"],"username":"check","credential":"c"}]}"#.into());
                }
                f.made += 1;
                f.ttls.push(serde_json::from_str::<serde_json::Value>(&body).unwrap()["ttl"].as_u64().unwrap());
                let n = f.made;
                (axum::http::StatusCode::CREATED, format!(r#"{{"iceServers":[{{"urls":["stun:s:3478"]}},{{"urls":["turn:t:3478?transport=udp"],"username":"user{n}","credential":"pass{n}"}}]}}"#))
            }),
        )
        .route(
            "/v1/turn/keys/{key}/credentials/{user}/revoke",
            post(|State(f): State<Shared>, Path((_, user)): Path<(String, String)>| async move {
                let mut f = f.lock().unwrap();
                f.revoked.push(user);
                if f.keeps {
                    return axum::http::StatusCode::INTERNAL_SERVER_ERROR;
                }
                axum::http::StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/client/v4/graphql",
            post(|State(f): State<Shared>, h: axum::http::HeaderMap, body: String| async move {
                assert_eq!(h["authorization"].to_str().unwrap(), "Bearer read-token");
                let mut f = f.lock().unwrap();
                f.asked.push(body);
                if f.strange {
                    return r#"{"data":null,"errors":[{"message":"no access to account-1 with read-token"}]}"#.into();
                }
                match f.used {
                    Some(pct) => format!(r#"{{"data":{{"viewer":{{"accounts":[{{"callsTurnUsageAdaptiveGroups":[{{"sum":{{"egressBytes":{}}}}}]}}]}}}},"errors":null}}"#, pct * turn::GB / 100),
                    None => r#"{"data":null,"errors":[{"message":"no access"}]}"#.into(),
                }
            }),
        )
        .with_state(f.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await });
    (format!("http://{addr}"), f)
}

/// 1 GB a month, room AAAA only, the traffic read every 100 ms.
fn config(api: &str) -> turn::Config {
    let vars = [
        ("STREAMER_TURN", "cloudflare"),
        ("STREAMER_TURN_KEY_ID", "key-1"),
        ("STREAMER_TURN_KEY_TOKEN", "key-token"),
        ("STREAMER_TURN_ROOMS", "AAAA"),
        ("STREAMER_TURN_BUDGET_GB", "1"),
        ("STREAMER_TURN_ACCOUNT_ID", "account-1"),
        ("STREAMER_TURN_ANALYTICS_TOKEN", "read-token"),
    ];
    let mut c = turn::Config::from_vars(&|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())).unwrap().unwrap();
    let turn::Provider::Cloudflare { api: a, .. } = &mut c.provider else { unreachable!() };
    *a = api.into();
    let m = c.meter.as_mut().unwrap();
    m.api = api.into();
    m.every = Duration::from_millis(100);
    c
}

async fn start(relay: Option<turn::Config>) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(server::serve(l, server::Server::with_relay(server::Config::default(), None, None, relay)));
    format!("ws://{addr}/ws")
}

struct Client(tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>);

impl Client {
    async fn join(url: &str, room: &str) -> (Self, Option<protocol::relay::Rules>) {
        Self::join_with(url, room, &[]).await
    }

    async fn join_with(url: &str, room: &str, pass: &[&str]) -> (Self, Option<protocol::relay::Rules>) {
        let (c, relay, _) = Self::join_or_back(url, room, pass, None).await;
        (c, relay)
    }

    /// With `resume` its place is taken back. Also gives what takes it back the next time.
    async fn join_or_back(url: &str, room: &str, pass: &[&str], resume: Option<Resume>) -> (Self, Option<protocol::relay::Rules>, Resume) {
        let (ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let mut c = Self(ws);
        c.send(ClientMsg::Join { room: room.into(), name: "n".into(), title: None, resume, pass: pass.iter().map(|p| p.to_string()).collect(), hidden: None, lock: None, back: None, tried: None }).await;
        match c.next().await {
            ServerMsg::Welcome { relay, id, token, .. } => (c, relay, Resume { id, token: token.unwrap() }),
            m => panic!("{m:?}"),
        }
    }

    async fn send(&mut self, m: ClientMsg) {
        self.0.send(Message::Text(m.to_json().into())).await.unwrap();
    }

    async fn next(&mut self) -> ServerMsg {
        // One deadline for all frames: the server's pings come every 2 s.
        let until = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let f = tokio::time::timeout_at(until, self.0.next()).await.expect("nothing within 3 s").unwrap().unwrap();
            if let Message::Text(t) = f {
                return protocol::parse_server(&t).unwrap();
            }
        }
    }

    async fn ask(&mut self) -> ServerMsg {
        self.send(ClientMsg::Relay).await;
        self.next().await
    }

    /// As `ask`, for a login, where phones may stream: how much of the month is used is told as it
    /// changes, maybe just before the answer.
    async fn ask_login(&mut self) -> protocol::relay::Login {
        let mut m = self.ask().await;
        while matches!(m, ServerMsg::Relay { login: None, .. }) {
            m = self.next().await;
        }
        login(m)
    }
}

fn login(m: ServerMsg) -> protocol::relay::Login {
    match m {
        ServerMsg::Relay { login: Some(l), .. } => l,
        m => panic!("no login: {m:?}"),
    }
}

fn refused(m: ServerMsg) -> String {
    match m {
        ServerMsg::Error { message } => message,
        m => panic!("not refused: {m:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_named_room_gets_a_login() {
    let (api, f) = provider().await;
    let url = start(Some(config(&api))).await;
    let (mut a, rules) = Client::join(&url, "AAAA").await;
    let allow = rules.expect("the room's rules in the Welcome").allow;
    assert!(allow.chat && allow.voice && !allow.stream && allow.max_file == 50 * turn::MB);
    let l = login(a.ask().await);
    assert_eq!((l.username.as_str(), l.urls.len()), ("user1", 1));
    assert!(l.ends.unwrap() > protocol::temp::now());
    // Asked again: the same one. Another member: their own.
    assert_eq!(login(a.ask().await), l);
    let (mut b, _) = Client::join(&url, "AAAA").await;
    assert_eq!(login(b.ask().await).username, "user2");

    let (mut other, rules) = Client::join(&url, "BBBB").await;
    assert_eq!(rules, None);
    assert_eq!(refused(other.ask().await), NOT_HERE);
    assert_eq!(f.lock().unwrap().made, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_relay_nothing_changes() {
    let url = start(None).await;
    let (mut a, rules) = Client::join(&url, "AAAA").await;
    assert_eq!(rules, None);
    assert_eq!(refused(a.ask().await), NOT_HERE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_fails_can_be_asked_again() {
    let (api, f) = provider().await;
    f.lock().unwrap().down = true;
    let url = start(Some(config(&api))).await;
    let (mut a, _) = Client::join(&url, "AAAA").await;
    assert_eq!(refused(a.ask().await), UNAVAILABLE);
    f.lock().unwrap().down = false;
    login(a.ask().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn rules_tighten_as_the_month_runs_out() {
    let (api, f) = provider().await;
    let url = start(Some(config(&api))).await;
    let (mut a, _) = Client::join(&url, "AAAA").await;
    login(a.ask().await);
    let mut step = async |pct: u64| {
        f.lock().unwrap().used = Some(pct);
        match a.next().await {
            ServerMsg::Relay { rules, login: None } => rules,
            m => panic!("{m:?}"),
        }
    };
    let r = step(80).await;
    assert_eq!((r.level, r.used_pct, r.allow.max_file), (Level::Warn, Some(80), 50 * turn::MB));
    let r = step(90).await;
    assert_eq!((r.level, r.allow.max_file, r.allow.voice, r.allow.chat), (Level::Limited, 0, true, true));
    assert!(f.lock().unwrap().revoked.is_empty());
    let r = step(100).await;
    assert!(r.level == Level::Off && r.allow.nothing());
    // Asked now: the rules, no login; the one given before is taken back.
    assert!(matches!(a.ask().await, ServerMsg::Relay { login: None, .. }));
    // The next month (or a bigger limit): said too, and a login can be had again.
    f.lock().unwrap().used = Some(0);
    assert!(matches!(a.next().await, ServerMsg::Relay { rules, login: None } if rules.level == Level::Normal));
    assert_eq!(login(a.ask().await).username, "user2");
    for _ in 0..30 {
        if !f.lock().unwrap().revoked.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let f = f.lock().unwrap();
    assert_eq!((f.revoked.as_slice(), f.made), (&["user1".to_string()][..], 2));
    assert!(f.asked[0].contains(r#""key":"key-1""#) && f.asked[0].contains(r#""account":"account-1""#), "{}", f.asked[0]);
}

/// Streams to phones in one room of two. Everyone there hears how much of the month is used, and when
/// the streams are over; the other room's rules never have them.
#[tokio::test(flavor = "multi_thread")]
async fn streams_to_phones_in_one_room() {
    let (api, f) = provider().await;
    let mut c = config(&api);
    c.rooms = turn::Rooms::All { open: false };
    c.phone = turn::PhoneStream { kbit: 4000, rooms: Some(turn::Rooms::Some { codes: ["AAAA".to_string()].into(), signed: false, open: false }), off: Some(70), idle_secs: 3600, hidden_secs: 60 };
    let url = start(Some(c)).await;
    let (mut a, ra) = Client::join(&url, "AAAA").await;
    let (mut b, rb) = Client::join(&url, "BBBB").await;
    assert_eq!((ra.unwrap().allow.phone_kbit, rb.unwrap().allow.phone_kbit), (4000, 0));
    let kbit = |m: ServerMsg| match m {
        ServerMsg::Relay { rules, .. } => (rules.used_pct, rules.allow.phone_kbit, rules.allow.voice),
        m => panic!("{m:?}"),
    };
    let first = (a.ask().await, b.ask().await);
    assert_eq!((kbit(first.0).1, kbit(first.1).1), (4000, 0));
    for (pct, left) in [(33, 4000), (70, 0)] {
        f.lock().unwrap().used = Some(pct);
        for (c, left) in [(&mut a, left), (&mut b, 0)] {
            // The first count (0 %) may come before.
            let mut got = kbit(c.next().await);
            while got.0 != Some(pct as u32) {
                got = kbit(c.next().await);
            }
            assert_eq!(got, (Some(pct as u32), left, true));
        }
    }
}

/// Turning the relay off needs nothing from the provider: with its logins impossible to take back,
/// and no new ones to be had, everyone is told all the same, and gets no login. Someone who came
/// while it was off and asked hears that it is back.
#[tokio::test(flavor = "multi_thread")]
async fn off_without_the_provider_s_help() {
    let (api, f) = provider().await;
    let url = start(Some(config(&api))).await;
    let (mut a, _) = Client::join(&url, "AAAA").await;
    login(a.ask().await);
    {
        let mut f = f.lock().unwrap();
        (f.keeps, f.down, f.used) = (true, true, Some(95));
    }
    assert!(matches!(a.next().await, ServerMsg::Relay { rules, login: None } if rules.level == Level::Off && rules.allow.nothing()));
    let (mut b, rules) = Client::join(&url, "AAAA").await;
    assert_eq!(rules.unwrap().level, Level::Off);
    assert!(matches!(a.next().await, ServerMsg::PeerJoined { .. }));
    while f.lock().unwrap().revoked.is_empty() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for c in [&mut a, &mut b] {
        assert!(matches!(c.ask().await, ServerMsg::Relay { rules, login: None } if rules.level == Level::Off));
    }
    {
        let mut f = f.lock().unwrap();
        (f.down, f.used) = (false, Some(0));
    }
    for c in [&mut a, &mut b] {
        while !matches!(c.next().await, ServerMsg::Relay { rules, login: None } if rules.level == Level::Normal) {}
        login(c.ask().await);
    }
}

/// A refused usage query is not "nothing used": the last level stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_count_keeps_the_level() {
    let (api, f) = provider().await;
    f.lock().unwrap().used = Some(94);
    let url = start(Some(config(&api))).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    f.lock().unwrap().used = None;
    let n = f.lock().unwrap().asked.len();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(f.lock().unwrap().asked.len() > n);
    let (_a, rules) = Client::join(&url, "AAAA").await;
    assert_eq!(rules.unwrap().level, Level::Limited);
}

/// A phone that gets its profile may need the relay as well: it is lent to the handover's room by
/// who comes with the code of a room that may use it, for as long as that room is open.
#[tokio::test(flavor = "multi_thread")]
async fn a_handover_borrows_the_relay_of_its_maker_s_room() {
    let (api, f) = provider().await;
    let mut c = config(&api);
    c.allow.voice = true;
    c.phone.kbit = 4000;
    let url = start(Some(c)).await;
    let room = "handover-GT7GSGEHZY96";
    let (mut pc, rules) = Client::join_with(&url, room, &["BBBB", "AAAA"]).await;
    let allow = rules.expect("the relay is lent").allow;
    assert!(allow.chat && !allow.voice && !allow.stream && allow.phone_kbit == 0);
    let (mut phone, rules) = Client::join(&url, room).await;
    assert!(rules.expect("for who comes to them too").allow.chat);
    assert!(matches!(pc.next().await, ServerMsg::PeerJoined { .. }));
    for c in [&mut pc, &mut phone] {
        let l = c.ask_login().await;
        let left = l.ends.unwrap() - protocol::temp::now();
        assert!((590..=600).contains(&left), "{left} s");
        assert_eq!(c.ask_login().await, l, "asked again: the same one");
    }
    let f = f.lock().unwrap();
    assert_eq!((f.made, f.ttls.as_slice()), (2, &[600, 600][..]));
}

/// The server is updated while a phone gets its profile: the relay is there for it on the new one,
/// whichever of the two is back first.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_keeps_the_relay_lent_to_a_handover() {
    let room = "handover-GT7GSGEHZY96";
    let up = |api: &str| {
        let s = server::Server::with_relay(server::Config::default(), server::TempKey::new(b"test-secret-only-for-these-tests"), None, Some(config(api)));
        async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = l.local_addr().unwrap();
            tokio::spawn(server::serve(l, s.clone()));
            (s, format!("http://{addr}"), format!("ws://{addr}/ws"))
        }
    };
    for phone_first in [true, false] {
        let (api, _f) = provider().await;
        let ((old, _, was), (_new, to, now)) = (up(&api).await, up(&api).await);
        let (_pc, _, pc) = Client::join_or_back(&was, room, &["AAAA"], None).await;
        let (_phone, _, phone) = Client::join_or_back(&was, room, &[], None).await;
        assert!(old.hand_over(&to, Duration::from_secs(5)).await);
        // (The PC's app says its rooms again.)
        let mut before = None;
        if !phone_first {
            before = Some(Client::join_or_back(&now, room, &["AAAA"], Some(pc)).await);
        }
        let (mut c, rules, me) = Client::join_or_back(&now, room, &[], Some(phone.clone())).await;
        assert_eq!(me.id, phone.id, "the same place");
        assert!(rules.expect("the relay is there").allow.chat, "the phone first: {phone_first}");
        c.ask_login().await;
        drop(before);
    }
}

/// Nobody gets a login through such a room who has none in a room of their own; one person's
/// devices never do.
#[tokio::test(flavor = "multi_thread")]
async fn service_rooms_give_a_stranger_no_relay() {
    let (api, f) = provider().await;
    let url = start(Some(config(&api))).await;
    for (room, pass) in [("handover-GT7GSGEHZY96", &[][..]), ("handover-5EKP0X62F4ET", &["BBBB", "handover-GT7GSGEHZY96"]), ("devices-GT7GSGEHZY96", &["AAAA"])] {
        let (mut c, rules) = Client::join_with(&url, room, pass).await;
        assert_eq!(rules, None, "{room}");
        assert_eq!(c.ask().await, ServerMsg::Error { message: NOT_HERE.into() }, "{room}");
    }
    assert_eq!(f.lock().unwrap().made, 0);
}

/// Keys the provider does not take are said with the names of their settings, never with the values.
#[tokio::test(flavor = "multi_thread")]
async fn wrong_keys_are_named_not_shown() {
    let (api, f) = provider().await;
    let relay = Arc::new(turn::Relay::new(config(&api)));
    let both = |r: Arc<turn::Relay>| async move { tokio::task::spawn_blocking(move || (r.check_key(), r.measure())).await.unwrap() };
    assert_eq!(both(relay.clone()).await, (Ok(true), Ok(())));
    assert!(f.lock().unwrap().checked);
    f.lock().unwrap().strange = true;
    let (key, count) = both(relay).await;
    let (key, count) = (key.unwrap_err(), count.unwrap_err());
    assert!(key.contains("401") && key.contains("STREAMER_TURN_KEY_ID") && key.contains("STREAMER_TURN_KEY_TOKEN"), "{key}");
    assert!(count.contains("no access to ...") && count.contains("STREAMER_TURN_ACCOUNT_ID") && count.contains("STREAMER_TURN_ANALYTICS_TOKEN"), "{count}");
    for v in ["key-1", "key-token", "read-token", "account-1"] {
        assert!(!key.contains(v) && !count.contains(v), "{v}: {key} / {count}");
    }
}
