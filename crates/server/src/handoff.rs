//! An update without a break: the server that is told to stop gives its members' places to the one
//! that took over its address (`POST /handoff`), and only then ends. Everyone's connection breaks
//! then, and each takes the place back with `Join::resume` as after any break: same id, nobody told,
//! and the direct voice and streams go on meanwhile.
//!
//! It works where the new server starts and gets the address before the old one is stopped. Signed
//! with the owner's secret (STREAMER_TEMP_SECRET), which both have.

use crate::{Outbox, Peer, Rooms, Server, TempKey};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::MethodRouter;
use protocol::{PeerId, PeerInfo};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A place takes under 1 KB, and a server has at most `MAX_CONNECTIONS` of them.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// An older one is refused (both servers' clocks are the host's).
const VALID_FOR: u64 = 60;
const TRY_EVERY: Duration = Duration::from_millis(500);

/// What tells one server from another at the same address.
pub(crate) struct Me {
    name: String,
    /// It gives its places away: it takes none.
    stopping: AtomicBool,
}

impl Default for Me {
    fn default() -> Self {
        Self { name: crate::new_token(0), stopping: AtomicBool::new(false) }
    }
}

#[derive(Serialize, Deserialize)]
struct Places {
    /// `Me::name` of the server that gives them.
    from: String,
    /// Unix seconds.
    at: u64,
    titles: HashMap<String, String>,
    places: Vec<Place>,
}

#[derive(Serialize, Deserialize)]
struct Place {
    info: PeerInfo,
    room: String,
    token: String,
    watching: HashSet<PeerId>,
    relay_told: bool,
}

pub(crate) fn route() -> MethodRouter<Arc<Server>> {
    axum::routing::post(take).layer(DefaultBodyLimit::max(MAX_BODY))
}

async fn take(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> (StatusCode, &'static str) {
    let Some(key) = &server.temp else { return (StatusCode::NOT_FOUND, "no secret here") };
    let signed = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(|mac| key.signed(&body, mac));
    let places = signed.then(|| serde_json::from_slice::<Places>(&body).ok()).flatten();
    let Some(places) = places.filter(|p| protocol::temp::now().abs_diff(p.at) <= VALID_FOR) else { return (StatusCode::FORBIDDEN, "not ours") };
    // The address still leads to the server that is stopping: it asks again.
    if places.from == server.me.name || server.me.stopping.load(Ordering::SeqCst) {
        return (StatusCode::CONFLICT, "stopping");
    }
    let n = server.take_places(places);
    println!("server: took over {n} places from the server before");
    (StatusCode::OK, "ok")
}

impl Rooms {
    fn places(&self, from: &str) -> Places {
        let place = |p: &Peer| Place { info: p.info.clone(), room: p.room.clone(), token: p.token.clone(), watching: p.watching.clone(), relay_told: p.relay_told };
        Places { from: from.into(), at: protocol::temp::now(), titles: self.titles.clone(), places: self.peers.values().map(place).collect() }
    }
}

impl Server {
    /// Each place waits for its member as after a broken connection. Who joined here already hears
    /// of them now.
    fn take_places(self: &Arc<Self>, given: Places) -> usize {
        let mut taken = vec![];
        {
            let mut rooms = self.rooms.lock().unwrap();
            for p in given.places {
                let id = p.info.id;
                // Given twice (the first answer was lost), and perhaps taken back already.
                if rooms.peers.contains_key(&id) {
                    continue;
                }
                let conn = self.next_conn.fetch_add(1, Ordering::Relaxed);
                if let Some(t) = given.titles.get(&p.room) {
                    rooms.titles.entry(p.room.clone()).or_insert_with(|| t.clone());
                }
                rooms.broadcast(&p.room, id, &protocol::ServerMsg::PeerJoined { peer: p.info.clone() });
                rooms.peers.insert(
                    id,
                    Peer { info: p.info, room: p.room, tx: Outbox::nowhere(), watching: p.watching, token: p.token, conn, away: true, relay: None, relay_told: p.relay_told, relay_asked: false },
                );
                taken.push((id, conn));
            }
        }
        for (id, conn) in &taken {
            self.broke(*id, *conn);
        }
        taken.len()
    }

    /// Gives every place to the server that now has the address `url` (`https://host`), asking for
    /// up to `within`; members stay connected here meanwhile. The process should end right after:
    /// what they do from here on is not passed on. False: nobody took them.
    pub async fn hand_over(self: &Arc<Self>, url: &str, within: Duration) -> bool {
        let Some(key) = self.temp.clone() else { return false };
        self.me.stopping.store(true, Ordering::SeqCst);
        let url = format!("{}/handoff", url.trim_end_matches('/'));
        let until = tokio::time::Instant::now() + within;
        let mut why = String::new();
        while tokio::time::Instant::now() < until {
            let places = self.rooms.lock().unwrap().places(&self.me.name);
            if places.places.is_empty() {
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

fn give(url: &str, key: &TempKey, places: &Places) -> Result<(), String> {
    let body = serde_json::to_vec(places).map_err(|e| e.to_string())?;
    let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).max_redirects(0).http_status_as_error(false).build();
    let r = ureq::Agent::from(config).post(url).header("Authorization", key.sign(&body)).header("Content-Type", "application/json").send(&body[..]);
    match r {
        Ok(r) if r.status().as_u16() == 200 => Ok(()),
        Ok(r) => Err(format!("answered {}", r.status())),
        Err(e) => Err(e.to_string()),
    }
}
