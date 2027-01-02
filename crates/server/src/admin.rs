//! The owner's page (`/admin`): the rooms of a server that opens only its owner's
//! (STREAMER_OWNER_ROOMS), and its settings; on any other server the settings alone. There is none
//! without STREAMER_ADMIN_PASSWORD. It shows no key, no password, and of who is in a room only how
//! many, without those hidden.

use crate::group::Seen;
use crate::{list, turn, Server};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The shortest password accepted, in characters.
pub const MIN_PASSWORD: usize = 16;
/// Wrong passwords taken in a minute from everyone together: who asks cannot be told apart for
/// sure behind a proxy. A session that is open goes on meanwhile.
const WRONG_PER_MINUTE: u32 = 30;
const SESSION: Duration = Duration::from_secs(12 * 3600);
const MAX_BODY: usize = 4096;
const COOKIE: &str = "backseat_admin";
/// Sent by the page with every change. Another site's page cannot send it without being asked first.
const OURS: &str = "x-backseat-admin";
/// The longest temporary room, in hours.
const MAX_HOURS: u64 = 24 * 366;

pub struct Admin {
    password: Vec<u8>,
    /// Updates of this server go without a break (`handoff`): shown among the settings.
    pub smooth_updates: bool,
    /// The minute of wrong passwords: since when, how many.
    wrong: Mutex<(Instant, u32)>,
}

impl Admin {
    /// None for a password too short to be one.
    pub fn new(password: &str, smooth_updates: bool) -> Option<Self> {
        (password.chars().count() >= MIN_PASSWORD).then(|| Self { password: password.into(), smooth_updates, wrong: Mutex::new((Instant::now(), 0)) })
    }

    fn mac(&self, what: &str) -> Hmac<Sha256> {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.password).expect("any key length");
        m.update(b"backseat-admin-v1:");
        m.update(what.as_bytes());
        m
    }

    /// Signed with the password, so it outlives a restart and ends with a changed password.
    fn session(&self, ends: u64) -> String {
        let mac: String = self.mac(&ends.to_string()).finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
        format!("{ends}.{mac}")
    }

    fn open(&self, headers: &HeaderMap, now: u64) -> bool {
        let cookies = headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';'));
        cookies.filter_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('=')).any(|s| {
            let Some((ends, mac)) = s.split_once('.') else { return false };
            ends.parse::<u64>().is_ok_and(|e| e > now) && crate::push::unhex(mac).is_some_and(|m| self.mac(ends).verify_slice(&m).is_ok())
        })
    }

    /// None: too many were wrong just now, and this one was not looked at.
    fn right(&self, password: &str, now: Instant) -> Option<bool> {
        let mut w = self.wrong.lock().unwrap();
        if now.duration_since(w.0) >= Duration::from_secs(60) {
            *w = (now, 0);
        }
        if w.1 >= WRONG_PER_MINUTE {
            return None;
        }
        // Signed with each and compared: as long for a near guess as for a far one.
        let mut given = Hmac::<Sha256>::new_from_slice(password.as_bytes()).expect("any key length");
        given.update(b"backseat-admin-v1:password");
        let right = self.mac("password").verify_slice(&given.finalize().into_bytes()).is_ok();
        w.1 += u32::from(!right);
        Some(right)
    }
}

pub(crate) fn routes() -> Router<Arc<Server>> {
    Router::new()
        .route("/admin", get(page))
        .route("/admin/state", get(state))
        .route("/admin/login", post(login))
        .route("/admin/logout", post(logout))
        .route("/admin/room", post(room))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

async fn page() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
            (header::REFERRER_POLICY, "no-referrer"),
            (HeaderName::from_static("x-robots-tag"), "noindex"),
        ],
        include_str!("admin.html"),
    )
        .into_response()
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-store")], body.to_string()).into_response()
}

fn refuse(status: StatusCode, why: &str) -> Response {
    answer(status, json!({ "error": why }))
}

/// `Err`: what to answer to who is not the owner. `change`: it has to come from our own page.
fn owner(server: &Server, headers: &HeaderMap, change: bool) -> Result<(), Box<Response>> {
    if change && !headers.contains_key(OURS) {
        return Err(refuse(StatusCode::FORBIDDEN, "not from the page").into());
    }
    match server.admin.get() {
        Some(a) if a.open(headers, protocol::temp::now()) => Ok(()),
        _ => Err(refuse(StatusCode::UNAUTHORIZED, "login").into()),
    }
}

/// `Secure` where the browser came by https; on one's own computer it is http.
fn cookie(headers: &HeaderMap, value: &str, age: u64) -> String {
    let secure = if crate::own_address(headers).is_some_and(|(https, _)| https) { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path=/admin; Max-Age={age}; HttpOnly; SameSite=Strict{secure}")
}

#[derive(Deserialize)]
struct Login {
    password: String,
}

async fn login(State(server): State<Arc<Server>>, headers: HeaderMap, body: String) -> Response {
    let Some(admin) = server.admin.get() else { return StatusCode::NOT_FOUND.into_response() };
    if !headers.contains_key(OURS) {
        return refuse(StatusCode::FORBIDDEN, "not from the page");
    }
    let Ok(l) = serde_json::from_str::<Login>(&body) else { return refuse(StatusCode::BAD_REQUEST, "bad request") };
    match admin.right(&l.password, Instant::now()) {
        None => refuse(StatusCode::TOO_MANY_REQUESTS, "too many"),
        Some(false) => {
            eprintln!("server: a wrong password for the admin page");
            refuse(StatusCode::FORBIDDEN, "wrong password")
        }
        Some(true) => {
            let session = admin.session(protocol::temp::now() + SESSION.as_secs());
            let mut r = answer(StatusCode::OK, server.admin_state(&server.far().await));
            r.headers_mut().insert(header::SET_COOKIE, cookie(&headers, &session, SESSION.as_secs()).parse().expect("ascii"));
            r
        }
    }
}

async fn logout(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    if let Err(r) = owner(&server, &headers, true) {
        return *r;
    }
    let mut r = answer(StatusCode::OK, json!({}));
    r.headers_mut().insert(header::SET_COOKIE, cookie(&headers, "", 0).parse().expect("ascii"));
    r
}

async fn state(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    match owner(&server, &headers, false) {
        Ok(()) => answer(StatusCode::OK, server.admin_state(&server.far().await)),
        Err(r) => *r,
    }
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Change {
    /// `hours`: how long it lasts; None: for good.
    Create { name: String, hours: Option<u64> },
    Rename { room: String, name: String },
    Delete { room: String },
    Restore { room: String },
    /// Rooms anyone made, known here by `TempKey::alias`, for the page does not get their codes.
    /// `Unlock` takes the password off.
    Unlock { alias: String },
    Close { alias: String },
    Reopen { alias: String },
    /// The room, by its code or its alias, gets server `to` of the group as its home.
    Move { room: String, to: u8 },
    /// Server `n` of the group is taken out of use (`on`), or back.
    Leave { n: u8, on: bool },
}

async fn room(State(server): State<Arc<Server>>, headers: HeaderMap, body: String) -> Response {
    if let Err(r) = owner(&server, &headers, true) {
        return *r;
    }
    let Ok(change) = serde_json::from_str::<Change>(&body) else { return refuse(StatusCode::BAD_REQUEST, "bad request") };
    let far = server.far().await;
    let done = match change {
        Change::Leave { n, on } => server.set_leaving(n, on).await.map(|()| None),
        change => server.change_rooms(change, &far),
    };
    match done {
        Ok(created) => {
            server.told().await;
            let mut s = server.admin_state(&far);
            s["created"] = created.into();
            answer(StatusCode::OK, s)
        }
        Err(why) => refuse(StatusCode::CONFLICT, why),
    }
}

/// What the other servers of the group say, by their numbers.
type Far = BTreeMap<u8, Seen>;

fn clean_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(protocol::MAX_TITLE_LEN).collect()
}

impl Server {
    /// Turns the admin page on. Only the first call counts.
    pub fn set_admin(&self, admin: Admin) {
        let _ = self.admin.set(admin);
    }

    /// Where the list of rooms is kept; without it the list ends with the process.
    pub fn set_store(&self, store: list::Store) {
        self.list.set_store(store);
    }

    /// Opens on this server but for being deleted: listed in the settings, signed and not ended, or made by anyone where they may.
    fn ours(&self, room: &str) -> bool {
        match self.temp.as_ref().and_then(|k| k.check(room)) {
            Some(ends) => protocol::temp::is_forever(ends) || ends > protocol::temp::now(),
            None => self.owner_only.as_ref().is_some_and(|l| l.contains(room)) || self.made_by_anyone(room),
        }
    }

    fn change_rooms(&self, change: Change, far: &Far) -> Result<Option<String>, &'static str> {
        if self.owner_only.is_none() {
            return Err("any room opens here");
        }
        let (room, done) = match change {
            Change::Leave { .. } => return Err("no such room"),
            Change::Unlock { alias } => {
                let room = self.by_alias(&alias, far).ok_or("no such room")?;
                let done = self.locks.of(&room, false) != crate::locks::Has::Nothing && self.locks.set(&room, None);
                (room, done)
            }
            Change::Close { alias } => {
                let room = self.by_alias(&alias, far).ok_or("no such room")?;
                (room.clone(), self.list.change(&room, |r| r.closed = true))
            }
            Change::Reopen { alias } => {
                let room = self.by_alias(&alias, far).ok_or("no such room")?;
                (room.clone(), self.list.change(&room, |r| r.closed = false))
            }
            Change::Move { room, to } => {
                let room = if self.ours(&room) { room } else { self.by_alias(&room, far).ok_or("no such room")? };
                let done = self.move_home(&room, to)?;
                (room, done)
            }
            Change::Create { name, hours } => {
                let key = self.temp.as_ref().ok_or("no secret")?;
                let ends = match hours {
                    None => protocol::temp::FOREVER,
                    Some(h) if (1..=MAX_HOURS).contains(&h) => protocol::temp::now() + h * 3600,
                    Some(_) => return Err("bad time"),
                };
                let known = self.list.all().0;
                // Two lasting codes differ in 20 bits only.
                let code = std::iter::repeat_with(|| key.make_on(ends, self.home_for_new())).find(|c| !known.contains_key(c)).expect("endless");
                let done = self.list.change(&code, |r| (r.name, r.made) = (clean_name(&name), true));
                self.tell_group();
                return if done { Ok(Some(code)) } else { Err("too many rooms") };
            }
            Change::Rename { room, .. } | Change::Delete { room } | Change::Restore { room } if !self.ours(&room) => return Err("no such room"),
            Change::Rename { room, name } => (room.clone(), self.list.change(&room, |r| r.name = clean_name(&name))),
            Change::Delete { room } => (room.clone(), self.list.change(&room, |r| r.closed = true)),
            Change::Restore { room } => (room.clone(), self.list.change(&room, |r| r.closed = false)),
        };
        if self.list.closed(&room) {
            self.end_room(&room);
        }
        self.tell_group();
        if done { Ok(None) } else { Err("too many rooms") }
    }

    /// Rooms anyone made that there is something to say of: with people in them, a password, or
    /// closed. The rest the server does not know.
    fn rooms_of_all(&self, far: &Far) -> BTreeSet<String> {
        let mut all: BTreeSet<String> = self.rooms.lock().unwrap().peers.values().filter(|p| !p.info.hidden).map(|p| p.room.clone()).collect();
        all.extend(far.values().flat_map(|s| s.people.keys().cloned()));
        all.extend(self.locks.locked());
        all.extend(self.list.all().0.into_iter().filter(|(_, r)| r.closed).map(|(room, _)| room));
        all.retain(|r| self.made_by_anyone(r));
        all
    }

    /// (Or by its code, from an invite the owner was sent.)
    fn by_alias(&self, alias: &str, far: &Far) -> Option<String> {
        if self.made_by_anyone(alias) {
            return Some(alias.into());
        }
        let key = self.temp.as_ref()?;
        self.rooms_of_all(far).into_iter().find(|r| key.alias(r) == alias)
    }

    /// What this server alone knows of its rooms. Who is hidden is not told of here either.
    pub(crate) fn seen_here(&self) -> Seen {
        let seen = self.list.all().1;
        let rooms = self.rooms.lock().unwrap();
        let mut people = HashMap::new();
        for p in rooms.peers.values().filter(|p| !p.info.hidden && protocol::service::kind(&p.room).is_none()) {
            *people.entry(p.room.clone()).or_default() += 1;
        }
        let titles = rooms.titles.clone();
        drop(rooms);
        // (Rooms with only hidden people in them are not told of.)
        let stay = self.occupied().into_iter().filter(|(room, stays)| *stays && people.contains_key(room)).map(|(room, _)| room).collect();
        Seen { people, titles, seen, stay }
    }

    /// What the page shows, with the rooms of the whole group.
    fn admin_state(&self, far: &Far) -> Value {
        let Seen { mut people, mut titles, seen: mut seen_all, stay: mut staying } = self.seen_here();
        let all = self.number().into_iter().flat_map(|me| people.keys().map(move |room| (room.clone(), me))).chain(far.iter().flat_map(|(n, s)| s.people.keys().map(|room| (room.clone(), *n))));
        let at: HashMap<String, u8> = all.collect();
        let here = people.values().sum::<usize>();
        for s in far.values() {
            s.people.iter().for_each(|(room, n)| *people.entry(room.clone()).or_default() += n);
            titles.extend(s.titles.clone());
            seen_all.extend(s.seen.iter().cloned());
            staying.extend(s.stay.iter().cloned());
        }
        // Of a room in a group: its home, where its people are, and whether they can go there now.
        let place = |code: &String| {
            let home = self.home_of(code)?;
            Some(json!({ "home": home, "at": at.get(code), "stays": staying.contains(code) }))
        };
        let mut rooms = vec![];
        if let Some(listed) = &self.owner_only {
            let records = self.list.all().0;
            let codes: BTreeSet<&String> = listed.iter().chain(records.keys()).chain(&seen_all).filter(|r| self.ours(r) && !self.made_by_anyone(r)).collect();
            for code in codes {
                let r = records.get(code);
                let from = if listed.contains(code) { "settings" } else if r.is_some_and(|r| r.made) { "here" } else { "seen" };
                let name = r.map(|r| r.name.clone()).filter(|n| !n.is_empty()).or_else(|| titles.get(code).cloned()).unwrap_or_default();
                rooms.push(json!({
                    "room": code, "name": name, "from": from, "ends": protocol::temp::ends(code), "people": people.get(code).unwrap_or(&0),
                    "deleted": r.is_some_and(|r| r.closed), "at": r.map_or(0, |r| r.at), "place": place(code),
                }));
            }
        }
        // Empty ones with a password are only counted: there may be thousands.
        let (mut open, mut empty) = (vec![], 0);
        if let (Some(_), Some(key)) = (self.open.get(), &self.temp) {
            for code in self.rooms_of_all(far) {
                let (n, closed) = (people.get(&code).copied().unwrap_or(0), self.list.closed(&code));
                if n == 0 && !closed {
                    empty += 1;
                    continue;
                }
                let locked = matches!(self.locks.of(&code, false), crate::locks::Has::Password { .. });
                open.push(json!({ "alias": key.alias(&code), "begins": code[..4], "people": n, "locked": locked, "closed": closed, "place": place(&code) }));
            }
        }
        let (store, why) = match self.list.state() {
            list::State::None => ("none", None),
            list::State::Reading => ("reading", None),
            list::State::Stored => ("stored", None),
            list::State::Writing => ("writing", None),
            list::State::Failed(why) => ("failed", Some(why)),
        };
        json!({
            "owner_only": self.owner_only.is_some(),
            "signed": self.temp.is_some(),
            "listed": self.owner_only.as_ref().map(|l| l.len()),
            "people": people.values().sum::<usize>(),
            "servers": self.servers(far, here),
            "rooms": rooms,
            "open": self.open.get().map(|_| json!({ "rooms": open, "empty_locked": empty })),
            "store": store,
            "store_error": why,
            "max_people": self.cfg.max_room_size,
            "grace": self.cfg.resume_grace.as_secs(),
            "max_connections": self.cfg.max_connections,
            "smooth_updates": self.admin.get().is_some_and(|a| a.smooth_updates),
            "relay": self.relay.as_ref().map(|r| relay_state(r)),
        })
    }
}

fn relay_state(r: &turn::Relay) -> Value {
    let (c, rules) = (&r.cfg, r.rules());
    json!({
        "provider": match c.provider { turn::Provider::Cloudflare { .. } => "Cloudflare", turn::Provider::Fixed { .. } => "TURN" },
        "rooms": match &c.rooms { turn::Rooms::All { .. } => json!("all"), turn::Rooms::Some { codes, signed, .. } => json!({ "listed": codes.len(), "signed": signed }) },
        "chat": rules.allow.chat, "voice": rules.allow.voice, "stream": rules.allow.stream,
        "phone_kbit": rules.allow.phone_kbit, "file_mb": rules.allow.max_file / turn::MB,
        "used_pct": rules.used_pct, "limit_gb": c.budget.as_ref().map(|b| b.bytes / turn::GB),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "a long password for tests";

    fn with(cookie: &str) -> HeaderMap {
        HeaderMap::from_iter([(header::COOKIE, cookie.parse().unwrap())])
    }

    #[test]
    fn a_session_is_its_passwords_and_ends() {
        let a = Admin::new(PASSWORD, false).unwrap();
        let s = a.session(1000);
        assert!(a.open(&with(&format!("x=1; {COOKIE}={s}")), 999));
        assert!(!a.open(&with(&format!("{COOKIE}={s}")), 1000), "over");
        assert!(!a.open(&with(&format!("{COOKIE}={}", s.replacen("1000", "9000", 1))), 999), "a later end");
        assert!(!a.open(&with(&format!("{COOKIE}=9000.")), 999));
        assert!(!a.open(&HeaderMap::new(), 999));
        assert!(!Admin::new("another long password", false).unwrap().open(&with(&format!("{COOKIE}={s}")), 999));
        assert!(Admin::new("short", false).is_none());
    }

    #[test]
    fn guesses_run_out_for_a_minute() {
        let (a, t) = (Admin::new(PASSWORD, false).unwrap(), Instant::now());
        assert_eq!(a.right(PASSWORD, t), Some(true));
        assert!((0..WRONG_PER_MINUTE).all(|_| a.right("a guess", t) == Some(false)));
        assert_eq!(a.right(PASSWORD, t), None, "not looked at, or guessing would go on");
        assert_eq!(a.right(PASSWORD, t + Duration::from_secs(61)), Some(true));
    }
}
