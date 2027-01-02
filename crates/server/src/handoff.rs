//! An update without a break: the server that is told to stop gives its members' places to the one
//! that took over its address (`POST /handoff`), and only then ends. Everyone's connection breaks
//! then, and each takes the place back with `Join::resume` as after any break: same id, nobody told,
//! and the direct voice and streams go on meanwhile.
//!
//! It works where the new server starts and gets the address before the old one is stopped. Signed
//! with the owner's secret (STREAMER_TEMP_SECRET), which both have.

use crate::{Outbox, Peer, Rooms, Server, TempKey};
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::routing::MethodRouter;
use protocol::{PeerId, PeerInfo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A place takes under 1 KB, and a server has at most `MAX_CONNECTIONS` and `MAX_LINES_IN_ALL` of them; the passwords 2 MB.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// An older one is refused (both servers' clocks are the host's).
const VALID_FOR: u64 = 60;
/// How long a request's body may take.
const READ_WITHIN: Duration = Duration::from_secs(5);
const TRY_EVERY: Duration = Duration::from_millis(500);

/// What tells one server from another at the same address.
pub(crate) struct Me {
    pub name: String,
    /// It gives its places away: it takes none.
    stopping: AtomicBool,
    /// One request's body is read at a time.
    one: tokio::sync::Semaphore,
}

impl Default for Me {
    fn default() -> Self {
        Self { name: crate::new_token(0), stopping: AtomicBool::new(false), one: tokio::sync::Semaphore::new(1) }
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
pub(crate) struct Places {
    /// `Me::name` of the server that gives them.
    from: String,
    titles: HashMap<String, String>,
    /// The rooms given, where it is not all of them: also those that everybody left meanwhile.
    #[serde(default)]
    rooms: HashSet<String>,
    pub places: Vec<Place>,
    /// The owner's list of rooms (`list`): the store may give the new server an older one.
    #[serde(default)]
    list: crate::list::Records,
    #[serde(default)]
    seen: HashSet<String>,
    /// Rooms' passwords (`locks`), also those not written to the store yet.
    #[serde(default)]
    locks: crate::locks::Records,
}

#[derive(PartialEq, Serialize, Deserialize)]
pub(crate) struct Place {
    pub info: PeerInfo,
    room: String,
    token: String,
    watching: HashSet<PeerId>,
    relay_told: bool,
    /// Who brought the relay to a handover's room may come back after the phone (a server before
    /// 0.6.0-beta.6 does not say it).
    #[serde(default)]
    lent: bool,
}

pub(crate) fn route() -> MethodRouter<Arc<Server>> {
    axum::routing::post(take)
}

async fn take(State(server): State<Arc<Server>>, request: Request) -> (StatusCode, &'static str) {
    let Some(key) = &server.temp else { return (StatusCode::NOT_FOUND, "no secret here") };
    const NOT_OURS: (StatusCode, &str) = (StatusCode::FORBIDDEN, "not ours");
    // Known by its header, before anything of the body is read: a stranger makes this server hold
    // nothing, and cannot take the one turn either.
    let auth = request.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let mut parts = auth.split(' ');
    let (Some(at), Some(head), Some(whole)) = (parts.next(), parts.next(), parts.next()) else { return NOT_OURS };
    let fresh = at.parse::<u64>().is_ok_and(|t| protocol::temp::now().abs_diff(t) <= VALID_FOR);
    if !fresh || !key.signed(&[at.as_bytes()], head) {
        return NOT_OURS;
    }
    let Ok(_one) = server.me.one.try_acquire() else { return (StatusCode::SERVICE_UNAVAILABLE, "busy") };
    let Ok(Ok(body)) = tokio::time::timeout(READ_WITHIN, axum::body::to_bytes(request.into_body(), MAX_BODY)).await else { return (StatusCode::BAD_REQUEST, "no places") };
    if !key.signed(&[at.as_bytes(), b":", &body], whole) {
        return NOT_OURS;
    }
    let Ok(places) = serde_json::from_slice::<Places>(&body) else { return (StatusCode::BAD_REQUEST, "no places") };
    // The address still leads to the server that is stopping: it asks again.
    if places.from == server.me.name || server.me.stopping.load(Ordering::SeqCst) {
        return (StatusCode::CONFLICT, "stopping");
    }
    let n = server.take_places(places);
    println!("server: took over {n} places from the server before");
    (StatusCode::OK, "ok")
}

impl Rooms {
    /// `rooms`: those of these alone.
    pub(crate) fn places(&self, from: &str, rooms: Option<&HashSet<String>>) -> Places {
        let place = |p: &Peer| Place { info: p.info.clone(), room: p.room.clone(), token: p.token.clone(), watching: p.watching.clone(), relay_told: p.relay_told, lent: p.lent };
        let of = |room: &String| rooms.is_none_or(|r| r.contains(room));
        let mut places: Vec<Place> = self.peers.values().filter(|p| of(&p.room)).map(place).collect();
        places.sort_by_key(|p| p.info.id);
        Places { from: from.into(), rooms: rooms.cloned().unwrap_or_default(), titles: self.titles.iter().filter(|(r, _)| of(r)).map(|(r, t)| (r.clone(), t.clone())).collect(), places, list: Default::default(), seen: Default::default(), locks: Default::default() }
    }
}

impl Places {
    pub fn by_room(self) -> HashMap<String, Vec<Place>> {
        let mut all: HashMap<String, Vec<Place>> = HashMap::new();
        for p in self.places {
            all.entry(p.room.clone()).or_default().push(p);
        }
        all
    }
}

impl Server {
    /// Nobody took the places over.
    pub(crate) fn go_on(&self) {
        self.me.stopping.store(false, Ordering::SeqCst);
    }

    pub(crate) fn stopping(&self) -> bool {
        self.me.stopping.load(Ordering::SeqCst)
    }

    /// Each place waits for its member as after a broken connection. Who joined here already hears
    /// of them now.
    fn take_places(self: &Arc<Self>, given: Places) -> usize {
        self.list.take(given.list, given.seen);
        self.locks.take(given.locks);
        self.given(&given.rooms);
        let mut taken = vec![];
        {
            let mut rooms = self.rooms.lock().unwrap();
            // Who left there since it was given the first time.
            let still: HashSet<_> = given.places.iter().map(|p| p.info.id).collect();
            let left: Vec<_> = rooms.peers.iter().filter(|(id, p)| p.away && p.given.as_ref() == Some(&given.from) && given.rooms.contains(&p.room) && !still.contains(id)).map(|(id, _)| *id).collect();
            left.into_iter().for_each(|id| rooms.remove(id));
            for p in given.places {
                let id = p.info.id;
                // Given twice: the first answer was lost, or something changed meanwhile. Perhaps taken back already.
                if let Some(mine) = rooms.peers.get_mut(&id) {
                    if mine.away && mine.token == p.token {
                        mine.watching = p.watching;
                        (mine.relay_told, mine.lent) = (p.relay_told, p.lent);
                        if mine.info != p.info {
                            mine.info = p.info.clone();
                            rooms.tell_of(&p.room, &p.info, &protocol::ServerMsg::PeerUpdated { peer: p.info.clone() });
                        }
                    }
                    continue;
                }
                let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
                if let Some(t) = given.titles.get(&p.room) {
                    rooms.titles.entry(p.room.clone()).or_insert_with(|| t.clone());
                }
                rooms.tell_of(&p.room, &p.info, &protocol::ServerMsg::PeerJoined { peer: p.info.clone() });
                rooms.peers.insert(
                    id,
                    Peer { info: p.info, room: p.room, tx: Outbox::nowhere(), watching: p.watching, token: p.token, conn, away: true, relay: None, lent: p.lent, relay_told: p.relay_told, relay_asked: false, given: self.group.get().map(|_| given.from.clone()), anew: None },
                );
                taken.push((id, conn));
            }
        }
        for (id, conn) in &taken {
            self.broke(*id, *conn);
        }
        self.end_closed();
        taken.len()
    }

    /// Gives every place to the server that now has the address `url` (`https://host`), asking for
    /// up to `within`; members stay connected here meanwhile. The process should end right after:
    /// what they do from here on is not passed on. False: nobody took them.
    pub async fn hand_over(self: &Arc<Self>, url: &str, within: Duration) -> bool {
        let Some(key) = self.temp.clone() else {
            eprintln!("server: the places are not handed over: that takes STREAMER_TEMP_SECRET");
            return false;
        };
        self.me.stopping.store(true, Ordering::SeqCst);
        let url = format!("{}/handoff", url.trim_end_matches('/'));
        let until = tokio::time::Instant::now() + within;
        let mut why = String::new();
        while tokio::time::Instant::now() < until {
            let mut places = self.rooms.lock().unwrap().places(&self.me.name, None);
            (places.list, places.seen) = self.list.all();
            places.locks = self.locks.all();
            if places.places.is_empty() && places.list.is_empty() && places.locks.is_empty() {
                return true;
            }
            let (n, url, key) = (places.places.len(), url.clone(), key.clone());
            let asked = tokio::task::spawn_blocking(move || give(&url, &key, &places)).await;
            match asked.unwrap_or_else(|_| Err("the request broke".into())) {
                Ok(()) => {
                    println!("server: gave {n} places to the new server");
                    return true;
                }
                Err(e) => why = e,
            }
            tokio::time::sleep(TRY_EVERY).await;
        }
        eprintln!("server: no server took the places over: {why}");
        false
    }
}

pub(crate) fn give(url: &str, key: &TempKey, places: &Places) -> Result<(), String> {
    let body = serde_json::to_vec(places).map_err(|e| e.to_string())?;
    let at = protocol::temp::now().to_string();
    let auth = format!("{at} {} {}", key.sign(&[at.as_bytes()]), key.sign(&[at.as_bytes(), b":", &body]));
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).max_redirects(0).http_status_as_error(false).build();
    let r = ureq::Agent::from(config).post(url).header("Authorization", auth).header("Content-Type", "application/json").send(&body[..]);
    match r {
        Ok(r) if r.status().as_u16() == 200 => Ok(()),
        Ok(r) => Err(format!("answered {}", r.status())),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;

    #[tokio::test]
    async fn who_leaves_while_a_room_moves_is_not_left_behind() {
        let s = Server::with_temp(Config::default(), TempKey::new(b"test-secret-only-for-these-tests"));
        s.set_group(0, "0=http://127.0.0.1:1", Default::default()).unwrap();
        let place = |id, room: &str| Place { info: PeerInfo { id, name: "a".into(), streaming: false, hidden: false, meets_hidden: true, about: None }, room: room.into(), token: "t".into(), watching: HashSet::new(), relay_told: false, lent: false };
        let give = |places| Places { from: "other".into(), titles: HashMap::new(), rooms: HashSet::from(["R".to_string()]), places, list: Default::default(), seen: Default::default(), locks: Default::default() };
        s.take_places(give(vec![place(1, "R"), place(2, "R")]));
        s.take_places(Places { rooms: HashSet::from(["Q".to_string()]), ..give(vec![place(3, "Q")]) });
        s.take_places(give(vec![place(1, "R")]));
        assert_eq!(s.peer_count(), 2);
        s.take_places(give(vec![]));
        assert_eq!(s.peer_count(), 1, "those of another room stay");
    }

    /// Who follows only after the place here was given up gets it back (`Server::took_over`).
    #[tokio::test]
    async fn a_room_given_here_was_elsewhere_until_now() {
        let s = Server::with_temp(Config::default(), TempKey::new(b"test-secret-only-for-these-tests"));
        s.set_group(0, "0=http://127.0.0.1:1", Default::default()).unwrap();
        assert!(!s.took_over("R"));
        s.take_places(Places { from: "other".into(), titles: HashMap::new(), rooms: HashSet::from(["R".to_string()]), places: vec![], list: Default::default(), seen: Default::default(), locks: Default::default() });
        assert!(s.took_over("R") && !s.took_over("Q"));
    }

    /// The store may give the new server a list from before the last change.
    #[tokio::test]
    async fn the_new_server_gets_the_list_too() {
        let server = || Server::with_rooms(Config::default(), TempKey::new(b"test-secret-only-for-these-tests"), Some(HashSet::from(["K7Q29XMB4TQ1".to_string()])));
        let (old, new) = (server(), server());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(crate::serve(l, new.clone()));
        assert!(old.list.change("K7Q29XMB4TQ1", |r| r.closed = true));
        assert!(old.locks.set("LOCKED", Some("sealed".into())));
        assert!(old.hand_over(&url, Duration::from_secs(5)).await);
        assert!(new.deleted("K7Q29XMB4TQ1"), "with nobody in a room as well");
        assert!(matches!(new.locks.of("LOCKED", true), crate::locks::Has::Password { is, .. } if is == "sealed"));
    }
}
