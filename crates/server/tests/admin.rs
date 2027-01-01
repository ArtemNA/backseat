//! The owner's page against a real server on localhost, with a store in place of Cloudflare's.

use axum::extract::State;
use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use protocol::{temp, ClientMsg, ServerMsg};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

const SECRET: &[u8] = b"test-secret-only-for-these-tests";
const PASSWORD: &str = "a password only for these tests";
const LISTED: &str = "K7Q29XMB4TQ1";

fn key() -> server::TempKey {
    server::TempKey::new(SECRET).unwrap()
}

/// Workers KV with one value: `up` false, it answers as at a used up limit.
#[derive(Clone, Default)]
struct Kv(Arc<Mutex<KvState>>);

#[derive(Default)]
struct KvState {
    value: Option<String>,
    down: bool,
    writes: usize,
    /// The rooms' passwords, kept under their own key.
    locks: Option<String>,
}

impl Kv {
    async fn start(&self) -> server::list::Store {
        async fn read(State(kv): State<Kv>) -> (StatusCode, String) {
            let s = kv.0.lock().unwrap();
            match &s.value {
                _ if s.down => (StatusCode::TOO_MANY_REQUESTS, "limit".into()),
                Some(v) => (StatusCode::OK, v.clone()),
                None => (StatusCode::NOT_FOUND, r#"{"success":false,"errors":[{"code":10009,"message":"get: 'key not found'"}]}"#.into()),
            }
        }
        async fn write(State(kv): State<Kv>, body: String) -> StatusCode {
            let mut s = kv.0.lock().unwrap();
            if s.down {
                return StatusCode::TOO_MANY_REQUESTS;
            }
            (s.value, s.writes) = (Some(body), s.writes + 1);
            StatusCode::OK
        }
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api = format!("http://{}", l.local_addr().unwrap());
        async fn read_locks(State(kv): State<Kv>) -> (StatusCode, String) {
            let s = kv.0.lock().unwrap();
            match &s.locks {
                _ if s.down => (StatusCode::TOO_MANY_REQUESTS, "limit".into()),
                Some(v) => (StatusCode::OK, v.clone()),
                None => (StatusCode::NOT_FOUND, "key not found".into()),
            }
        }
        async fn write_locks(State(kv): State<Kv>, body: String) {
            kv.0.lock().unwrap().locks = Some(body);
        }
        let locks = axum::routing::get(read_locks).put(write_locks);
        let app = axum::Router::new().route("/client/v4/accounts/a/storage/kv/namespaces/n/values/backseat-locks", locks).route("/client/v4/accounts/a/storage/kv/namespaces/n/values/backseat-rooms", axum::routing::get(read).put(write)).with_state(self.clone());
        tokio::spawn(async move { axum::serve(l, app).await });
        server::list::Store { account: "a".into(), namespace: "n".into(), token: "t".into(), api }
    }

    fn down(&self, down: bool) {
        self.0.lock().unwrap().down = down;
    }

    /// Waits until the stored list says so of `room`.
    async fn holds(&self, room: &str, closed: bool) {
        within(10, || {
            let v: Option<Value> = self.0.lock().unwrap().value.as_deref().map(|v| serde_json::from_str(v).unwrap());
            v.is_some_and(|v| v[room]["closed"] == closed)
        })
        .await;
    }
}

async fn within(secs: u64, mut f: impl FnMut() -> bool) {
    let until = tokio::time::Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(tokio::time::Instant::now() < until, "not in {secs} s");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

struct Site {
    host: String,
    cookie: Mutex<String>,
}

impl Site {
    async fn start(owner_only: bool, password: Option<&str>, store: Option<server::list::Store>) -> Self {
        let listed = owner_only.then(|| HashSet::from([LISTED.to_string()]));
        let s = server::Server::with_rooms(server::Config::default(), Some(key()), listed);
        if let Some(p) = password {
            s.set_admin(server::admin::Admin::new(p, true).unwrap());
        }
        if let Some(store) = store {
            s.set_store(store);
        }
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = l.local_addr().unwrap().to_string();
        tokio::spawn(server::serve(l, s));
        Self { host, cookie: Mutex::default() }
    }

    /// Where anyone makes rooms, and passwords are written at once.
    async fn open(store: Option<server::list::Store>) -> Self {
        let cfg = server::Config { write_locks: Duration::from_millis(100), ..server::Config::default() };
        let s = server::Server::with_rooms(cfg, Some(key()), Some(HashSet::from([LISTED.to_string()])));
        s.set_admin(server::admin::Admin::new(PASSWORD, true).unwrap());
        s.set_open(server::open::Open::new(None).unwrap());
        if let Some(store) = store {
            s.set_store(store);
        }
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let host = l.local_addr().unwrap().to_string();
        tokio::spawn(server::serve(l, s));
        Self { host, cookie: Mutex::default() }
    }

    async fn say(&self, m: ClientMsg) -> (Ws, ServerMsg) {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws", self.host)).await.unwrap();
        ws.send(Message::Text(m.to_json().into())).await.unwrap();
        let got = next(&mut ws).await.unwrap();
        (ws, got)
    }

    /// A room with `password`: its code and its maker's key.
    async fn locked(&self, password: &str) -> (String, String) {
        let (mut ws, got) = self.say(ClientMsg::Create { answer: None, locked: true }).await;
        let ServerMsg::Task { task, bits } = got else { panic!("{got:?}") };
        ws.send(Message::Text(ClientMsg::Create { answer: protocol::make::solve(&task, bits), locked: true }.to_json().into())).await.unwrap();
        let Some(ServerMsg::Created { room, key: Some(key) }) = next(&mut ws).await else { panic!("no room") };
        let lock = Some(protocol::make::lock(&room, password));
        assert!(matches!(self.say(ClientMsg::Lock { room: room.clone(), key: key.clone(), lock }).await.1, ServerMsg::Locked { locked: true, .. }));
        (room, key)
    }

    async fn enter(&self, room: &str, password: Option<&str>) -> (Ws, Result<(), String>) {
        let lock = password.map(|p| protocol::make::lock(room, p));
        let (ws, got) = self.say(ClientMsg::Join { room: room.into(), name: "Ann".into(), title: Some("Our secret plans".into()), resume: None, pass: vec![], hidden: None, lock, back: None, tried: None }).await;
        let r = match got {
            ServerMsg::Welcome { .. } => Ok(()),
            ServerMsg::Error { message } => Err(message),
            other => panic!("unexpected {other:?}"),
        };
        (ws, r)
    }

    /// One request; `ours`: with the page's header. The status, the Set-Cookie and the body.
    async fn ask(&self, path: &str, body: Option<Value>, ours: bool) -> (u16, Option<String>, String) {
        let (url, cookie) = (format!("http://{}{path}", self.host), self.cookie.lock().unwrap().clone());
        tokio::task::spawn_blocking(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(5))).build().into();
            let mut r = match body {
                Some(b) => {
                    let mut q = agent.post(url).header("Cookie", cookie);
                    if ours {
                        q = q.header("X-Backseat-Admin", "1");
                    }
                    q.send(b.to_string()).unwrap()
                }
                None => agent.get(url).header("Cookie", cookie).call().unwrap(),
            };
            let set = r.headers().get("set-cookie").map(|v| v.to_str().unwrap().to_string());
            (r.status().as_u16(), set, r.body_mut().read_to_string().unwrap())
        })
        .await
        .unwrap()
    }

    async fn login(&self) {
        let (status, set, _) = self.ask("/admin/login", Some(json!({ "password": PASSWORD })), true).await;
        assert_eq!(status, 200);
        let set = set.unwrap();
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict") && set.contains("Path=/admin"), "{set}");
        *self.cookie.lock().unwrap() = set.split(';').next().unwrap().into();
    }

    async fn state(&self) -> Value {
        let (status, _, body) = self.ask("/admin/state", None, false).await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    async fn change(&self, body: Value) -> Value {
        let (status, _, text) = self.ask("/admin/room", Some(body), true).await;
        assert_eq!(status, 200, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    async fn create(&self, name: &str, hours: Option<u64>) -> String {
        self.change(json!({ "do": "create", "name": name, "hours": hours })).await["created"].as_str().unwrap().into()
    }

    async fn join(&self, room: &str, hidden: Option<bool>) -> (Ws, Result<(), String>) {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/ws", self.host)).await.unwrap();
        let m = ClientMsg::Join { room: room.into(), name: "Ann".into(), title: None, resume: None, pass: vec![], hidden, lock: None, back: None, tried: None };
        ws.send(Message::Text(m.to_json().into())).await.unwrap();
        let r = match next(&mut ws).await {
            Some(ServerMsg::Welcome { .. }) => Ok(()),
            Some(ServerMsg::Error { message }) => Err(message),
            other => panic!("unexpected {other:?}"),
        };
        (ws, r)
    }

    async fn opens(&self, room: &str) -> bool {
        self.join(room, None).await.1.is_ok()
    }
}

async fn next(ws: &mut Ws) -> Option<ServerMsg> {
    loop {
        match tokio::time::timeout(Duration::from_secs(3), ws.next()).await.expect("nothing came") {
            Some(Ok(Message::Text(t))) => return Some(protocol::parse_server(&t).unwrap()),
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

fn room<'a>(state: &'a Value, code: &str) -> &'a Value {
    state["rooms"].as_array().unwrap().iter().find(|r| r["room"] == code).unwrap_or_else(|| panic!("{code} is not in {state}"))
}

#[tokio::test]
async fn no_password_no_page() {
    let s = Site::start(true, None, None).await;
    for path in ["/admin", "/admin/state", "/nothing"] {
        assert_eq!(s.ask(path, None, false).await.0, 404, "{path}");
    }
}

#[tokio::test]
async fn a_stranger_learns_and_changes_nothing() {
    let s = Site::start(true, Some(PASSWORD), None).await;
    let (status, _, page) = s.ask("/admin", None, false).await;
    assert!(status == 200 && !page.contains(LISTED));
    let (status, _, body) = s.ask("/admin/state", None, false).await;
    assert_eq!((status, body.as_str()), (401, r#"{"error":"login"}"#));
    let delete = json!({ "do": "delete", "room": LISTED });
    assert_eq!(s.ask("/admin/room", Some(delete.clone()), true).await.0, 401);
    let (status, set, _) = s.ask("/admin/login", Some(json!({ "password": "a guess at the password" })), true).await;
    assert_eq!((status, set), (403, None));
    // The owner's browser, led by another site's page.
    s.login().await;
    assert_eq!(s.ask("/admin/room", Some(delete), false).await.0, 403);
    assert!(s.opens(LISTED).await);
}

#[tokio::test]
async fn a_room_is_made_deleted_and_restored() {
    let s = Site::start(true, Some(PASSWORD), None).await;
    s.login().await;
    let (lasting, day) = (s.create(" Friday\n games ", None).await, s.create("", Some(24)).await);
    let state = s.state().await;
    assert_eq!((&room(&state, &lasting)["name"], &room(&state, &lasting)["ends"]), (&json!("Friday games"), &Value::Null));
    assert!(room(&state, &day)["ends"].as_u64().unwrap().abs_diff(temp::now() + 24 * 3600) < 5);
    assert_eq!(room(&state, LISTED)["from"], "settings");

    for code in [&lasting, LISTED] {
        let (mut ws, r) = s.join(code, None).await;
        r.unwrap();
        let (mut hidden, r) = s.join(code, Some(true)).await;
        r.unwrap();
        assert_eq!(room(&s.state().await, code)["people"], 1, "the hidden one is not told of");
        let state = s.change(json!({ "do": "delete", "room": code })).await;
        assert!(room(&state, code)["deleted"] == true && room(&state, code)["people"] == 0);
        // (Ann is not told of the hidden one, who hears of Ann.)
        assert_eq!(next(&mut ws).await, Some(ServerMsg::Error { message: temp::ENDED.into() }));
        assert_eq!(next(&mut ws).await, None, "still connected");
        while next(&mut hidden).await.is_some() {}
        assert_eq!(s.join(code, None).await.1, Err(temp::ENDED.to_string()));
        assert!(s.ask(&format!("/j/{code}"), None, false).await.2.contains("ENDED=1"), "the invite's page says it ended");
        s.change(json!({ "do": "restore", "room": code })).await;
        assert!(s.opens(code).await);
    }
    assert!(s.opens(&day).await, "the other room is left alone");
}

#[tokio::test]
async fn a_room_made_elsewhere_is_seen_once_joined_and_a_forged_one_never() {
    let s = Site::start(true, Some(PASSWORD), None).await;
    s.login().await;
    let code = key().make(temp::FOREVER);
    assert_eq!(s.state().await["rooms"].as_array().unwrap().len(), 1);
    assert!(s.opens(&code).await);
    assert_eq!(room(&s.state().await, &code)["from"], "seen");
    let forged = server::TempKey::new(b"somebody-elses-secret-123").unwrap().make(temp::FOREVER);
    assert!(!s.opens(&forged).await);
    assert_eq!(s.ask("/admin/room", Some(json!({ "do": "rename", "room": forged, "name": "x" })), true).await.0, 409);
    assert_eq!(s.state().await["rooms"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn where_any_room_opens_there_is_only_information() {
    let s = Site::start(false, Some(PASSWORD), None).await;
    s.login().await;
    assert!(s.opens("ABCDEFGHJKMN").await);
    let state = s.state().await;
    assert_eq!((&state["owner_only"], &state["rooms"]), (&json!(false), &json!([])));
    assert_eq!(s.ask("/admin/room", Some(json!({ "do": "create", "name": "x", "hours": null })), true).await.0, 409);
}

#[tokio::test]
async fn the_list_outlives_a_restart() {
    let kv = Kv::default();
    let s = Site::start(true, Some(PASSWORD), Some(kv.start().await)).await;
    s.login().await;
    let code = s.create("Kept", None).await;
    s.change(json!({ "do": "delete", "room": LISTED })).await;
    kv.holds(&code, false).await;
    kv.holds(LISTED, true).await;
    // Joining writes nothing.
    let writes = kv.0.lock().unwrap().writes;
    for _ in 0..5 {
        assert!(s.opens(&code).await && s.opens(&key().make(temp::FOREVER)).await);
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(kv.0.lock().unwrap().writes, writes);

    // The page is not needed for what was deleted to stay so.
    let bare = Site::start(true, None, Some(kv.start().await)).await;
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    while bare.join(LISTED, None).await.1 != Err(temp::ENDED.to_string()) {
        assert!(tokio::time::Instant::now() < until, "a deleted room opened");
    }
    let s = Site::start(true, Some(PASSWORD), Some(kv.start().await)).await;
    s.login().await;
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    while s.state().await["store"] != "stored" {
        assert!(tokio::time::Instant::now() < until);
    }
    assert_eq!(room(&s.state().await, &code)["name"], "Kept");
}

/// The store refuses everything at the start: rooms work, nothing it holds is written over, and
/// once it answers the change made meanwhile is stored and what it says is deleted closes.
#[tokio::test]
async fn a_store_that_does_not_answer_stops_no_room() {
    let kv = Kv::default();
    kv.0.lock().unwrap().value = Some(json!({ LISTED: { "closed": true, "at": 5 } }).to_string());
    kv.down(true);
    let s = Site::start(true, Some(PASSWORD), Some(kv.start().await)).await;
    s.login().await;
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    while s.state().await["store"] != "failed" {
        assert!(tokio::time::Instant::now() < until);
    }
    let code = s.create("Made meanwhile", None).await;
    let (mut inside, r) = s.join(LISTED, None).await;
    r.expect("a room of the settings opens without the store");
    assert!(s.opens(&code).await && s.opens(&key().make(temp::now() + 60)).await);
    kv.down(false);
    assert_eq!(told(&mut inside).await, Some(ServerMsg::Error { message: temp::ENDED.into() }));
    kv.holds(&code, false).await;
    kv.holds(LISTED, true).await;
    assert_eq!(s.join(LISTED, None).await.1, Err(temp::ENDED.to_string()));
}

/// The next message, however long the server takes to ask the store again (5 s).
async fn told(ws: &mut Ws) -> Option<ServerMsg> {
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    loop {
        match tokio::time::timeout_at(until, ws.next()).await.expect("nothing came") {
            Some(Ok(Message::Text(t))) => return Some(protocol::parse_server(&t).unwrap()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            _ => return None,
        }
    }
}

#[tokio::test]
async fn the_owner_takes_a_password_off_and_closes_a_room_without_learning_which() {
    let s = Site::open(None).await;
    s.login().await;
    let (code, _) = s.locked("a password").await;
    assert_eq!(s.state().await["open"], json!({ "rooms": [], "empty_locked": 1 }));
    assert!(s.ask(&format!("/j/{code}"), None, false).await.0 == 200, "its invite has a page");
    let (mut inside, r) = s.enter(&code, Some("a password")).await;
    r.unwrap();
    let state = s.state().await;
    let r = &state["open"]["rooms"][0];
    assert_eq!((&r["people"], &r["locked"], &r["closed"], r["begins"].as_str()), (&json!(1), &json!(true), &json!(false), Some(&code[..4])));
    let all = state.to_string();
    assert!(!all.contains(&code) && !all.contains("secret plans") && !all.contains(&protocol::make::lock(&code, "a password")), "{all}");

    let alias = r["alias"].clone();
    s.change(json!({ "do": "unlock", "alias": alias })).await;
    assert_eq!(s.enter(&code, None).await.1, Ok(()));
    let state = s.change(json!({ "do": "close", "alias": alias })).await;
    assert_eq!(state["open"]["rooms"][0]["closed"], true);
    assert!(!state.to_string().contains(&code));
    while told(&mut inside).await.is_some_and(|m| m != ServerMsg::Error { message: temp::ENDED.into() }) {}
    assert_eq!(s.enter(&code, None).await.1, Err(temp::ENDED.to_string()));
    s.change(json!({ "do": "reopen", "alias": alias })).await;
    // From an invite somebody complained of, with nobody in the room.
    let (other, _) = s.locked("a password").await;
    s.change(json!({ "do": "unlock", "alias": other })).await;
    assert_eq!(s.enter(&other, None).await.1, Ok(()));
    s.change(json!({ "do": "close", "alias": other })).await;
    assert_eq!(s.enter(&other, None).await.1, Err(temp::ENDED.to_string()));
    assert_eq!(s.ask("/admin/room", Some(json!({ "do": "close", "alias": "0".repeat(32) })), true).await.0, 409);
}

/// A password outlives a restart; while it is not known the room is shut, and the store has nothing to
/// come in with.
#[tokio::test]
async fn a_password_outlives_a_restart() {
    let kv = Kv::default();
    let s = Site::open(Some(kv.start().await)).await;
    let (code, key) = s.locked("a password").await;
    within(10, || kv.0.lock().unwrap().locks.as_ref().is_some_and(|l| l.contains(&code))).await;
    assert!(!kv.0.lock().unwrap().locks.as_ref().unwrap().contains(&protocol::make::lock(&code, "a password")));

    kv.down(true);
    let s = Site::open(Some(kv.start().await)).await;
    assert_eq!(s.enter(&code, Some("a password")).await.1, Err(temp::STARTING.to_string()));
    kv.down(false);
    let until = tokio::time::Instant::now() + Duration::from_secs(12);
    while s.enter(&code, Some("a password")).await.1 == Err(temp::STARTING.to_string()) {
        assert!(tokio::time::Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(s.enter(&code, Some("a passwore")).await.1, Err(temp::WRONG_PASSWORD.to_string()));
    assert_eq!(s.enter(&code, Some("a password")).await.1, Ok(()));

    // Lost: shut until its maker, whose key is still good, sets one again.
    let s = Site::open(None).await;
    assert_eq!(s.enter(&code, Some("a password")).await.1, Err(temp::NO_PASSWORD.to_string()));
    let lock = Some(protocol::make::lock(&code, "a new one"));
    assert!(matches!(s.say(ClientMsg::Lock { room: code.clone(), key, lock }).await.1, ServerMsg::Locked { .. }));
    assert_eq!(s.enter(&code, Some("a new one")).await.1, Ok(()));
}
