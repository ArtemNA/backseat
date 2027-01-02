//! Several servers of one owner that work as one (STREAMER_GROUP).
//!
//! A room lives on one server at a time. Its home is in its signed code (`TempKey::home`), and while
//! the home is away the next one in an order that everybody counts alike from the code (`order`)
//! keeps it: so a whole room meets in one place, and the rooms of a server that went down spread over
//! all the others. Nobody is in charge. Every server asks every other one how it is each few seconds
//! (`Hello`), and both sides tell what changed in the list of rooms and in their passwords.
//!
//! A server takes another's room only when most of the group does not see that one. Of two servers
//! each decides alone: with the way between them cut a room may be on both, until the way is back and
//! one gives it to the other (`Hello::claims`). A room goes home after the home was up for a while
//! (`Timing::stable`), the way places go to a new server at an update (`handoff`).
//!
//! The owner may give a room another home (`Server::move_home`). That is kept in the list of rooms,
//! which all servers have; the code stays as it is.

use crate::{Server, TempKey};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use protocol::{service, temp, ServerMsg};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The highest number of a server.
pub const MAX_NUMBER: u8 = temp::MAX_HOME;
/// So many questions in a row with no answer: that server is not there.
const MISSES: u32 = 3;
/// After an answer that did not come the next question is sooner.
const ASK_AGAIN: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 8 * 1024 * 1024;
/// An older question is refused.
const VALID_FOR: u64 = 60;
const SIGNED: &str = "x-backseat-signed";
/// Addresses a member of a room is told besides ours.
const OTHERS: usize = 4;
/// A server's ids go up by this, from its number on.
pub(crate) const IDS_APART: u64 = MAX_NUMBER as u64 + 1;
const MAX_HOMES: usize = 20_000;
/// A room is given to another server at most so often, should it change meanwhile each time.
const MOVE_ROUNDS: u32 = 4;
/// A server takes no new rooms from so many percent of its connections on, until it is below the other.
const BUSY: (u32, u32) = (80, 70);
/// The same for how late it does what it set a time for, in ms.
const LATE: (u32, u32) = (250, 100);

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// Between two questions to a server that answers.
    pub every: Duration,
    /// How long an answer may take.
    pub within: Duration,
    /// So long a server is up before it gets a room that another keeps for it, and so long at least
    /// a room stays where it went.
    pub stable: Duration,
}

/// A change is said to be done after at most so long (`Server::told`).
const TOLD_WITHIN: Duration = Duration::from_secs(2);

impl Default for Timing {
    fn default() -> Self {
        Self { every: Duration::from_secs(5), within: Duration::from_secs(3), stable: Duration::from_secs(300) }
    }
}

/// Counts changes of a set of records, so that another server gets only those it does not have.
#[derive(Default)]
pub(crate) struct Marks {
    at: HashMap<String, u64>,
    pub last: u64,
}

impl Marks {
    pub fn mark(&mut self, room: &str) {
        self.last += 1;
        self.at.insert(room.into(), self.last);
    }

    /// Of `records`, those changed after `seen`.
    pub fn since<R: Clone>(&self, records: &HashMap<String, R>, seen: u64) -> HashMap<String, R> {
        if seen >= self.last {
            return HashMap::new();
        }
        records.iter().filter(|(room, _)| self.at.get(*room).is_none_or(|n| *n > seen)).map(|(k, r)| (k.clone(), r.clone())).collect()
    }
}

/// How far one server has the other's changes: of which start of it, in the list and in the passwords.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Have {
    start: String,
    list: u64,
    locks: u64,
}

/// What two servers tell each other, as a question and as its answer.
#[derive(Serialize, Deserialize)]
struct Hello {
    from: u8,
    url: String,
    /// Names this start of the server.
    start: String,
    /// All servers it sees, itself too: one that is gone for good is forgotten with the settings.
    members: BTreeMap<u8, String>,
    /// Those it does not see.
    away: BTreeSet<u8>,
    #[serde(default)]
    leaving: bool,
    #[serde(default)]
    busy: bool,
    #[serde(default)]
    load: u32,
    /// Its changes up to here are in `list` and `locks`, from where the other had them.
    here: Have,
    /// How far it has the other's.
    #[serde(default)]
    have: Option<Have>,
    #[serde(default)]
    list: crate::list::Records,
    #[serde(default)]
    locks: crate::locks::Records,
    /// Rooms it keeps that are the other's. True: someone there has an app that finds the room
    /// nowhere else, so it stays.
    #[serde(default)]
    keeps: HashMap<String, bool>,
    /// Rooms the other is to give it at once: there are people of them on both.
    #[serde(default)]
    claims: Vec<String>,
}

struct Member {
    url: String,
    up: bool,
    /// Since when, of this start of it.
    since: Instant,
    misses: u32,
    /// It proved that it is ours: it gets our lists.
    ours: bool,
    start: String,
    away: BTreeSet<u8>,
    leaving: bool,
    busy: bool,
    load: u32,
    /// How far we have its changes, and it ours.
    have: Option<Have>,
    has: Option<Have>,
    keeps: HashMap<String, bool>,
}

impl Member {
    fn new(url: String) -> Self {
        Self { url, up: false, since: Instant::now(), misses: 0, ours: false, start: String::new(), away: BTreeSet::new(), leaving: false, busy: false, load: 0, have: None, has: None, keeps: HashMap::new() }
    }
}

#[derive(Default)]
struct Known {
    members: BTreeMap<u8, Member>,
    /// Every one of them was asked once: before that this server lets nobody in, for it does not
    /// know which rooms were closed meanwhile, nor who keeps its own.
    ready: bool,
    leaving: bool,
    busy: bool,
    load: u32,
    late_ms: u32,
    /// Rooms of others that are here, since when.
    guests: HashMap<String, Instant>,
    /// Our own rooms that another server keeps or kept, with when we last knew so.
    away: HashMap<String, Instant>,
    /// Rooms on their way to another server.
    moving: HashSet<String>,
    /// Rooms another server claims.
    claimed: HashMap<String, u8>,
    /// Rooms the owner gave another home, and when: they go there at once, not after `Timing::stable`.
    /// Kept for a while without the room too, for it may be on its way here from elsewhere.
    sent: HashMap<String, Instant>,
}

pub(crate) struct Group {
    n: u8,
    url: String,
    key: TempKey,
    start: String,
    timing: Timing,
    agent: ureq::Agent,
    known: Mutex<Known>,
    /// Homes of rooms asked for: a signature for each server of the group takes a while.
    homes: Mutex<HashMap<String, u8>>,
    /// Goes up when the others are to be asked at once.
    now: watch::Sender<u64>,
}

/// Where a room is.
#[derive(Debug, PartialEq)]
enum Place {
    Here,
    There(u8),
    /// Nobody knows yet: it is asked again in a moment.
    Unknown,
}

/// How far `n` is from being the one for `room` after its home: the highest is the next.
fn score(room: &str, n: u8) -> u64 {
    let h = Sha256::new().chain_update(b"backseat-next-v1:").chain_update([n]).chain_update(room).finalize();
    u64::from_be_bytes(h[..8].try_into().unwrap())
}

/// `https://host` as the apps take it.
fn ws(url: &str) -> String {
    format!("ws{}/ws", url.strip_prefix("http").unwrap_or(url))
}

impl Group {
    fn new(key: TempKey, n: u8, members: &str, timing: Timing) -> Result<Self, String> {
        let mut all = BTreeMap::new();
        for one in members.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let bad = || format!("STREAMER_GROUP: {one:?} is not NUMBER=https://host");
            let (k, url) = one.split_once('=').ok_or_else(bad)?;
            let k = k.trim().parse::<u8>().ok().filter(|k| *k <= MAX_NUMBER).ok_or_else(bad)?;
            let url = address(url).ok_or_else(bad)?;
            if all.insert(k, url).is_some() {
                return Err(format!("STREAMER_GROUP names two servers with the number {k}"));
            }
        }
        let url = all.remove(&n).ok_or(format!("STREAMER_GROUP does not name this server, {n} (STREAMER_NUMBER)"))?;
        let known = Known { ready: all.is_empty(), members: all.into_iter().map(|(k, u)| (k, Member::new(u))).collect(), ..Known::default() };
        let config = ureq::Agent::config_builder().timeout_global(Some(timing.within)).max_redirects(0).http_status_as_error(false).max_idle_connections_per_host(1).max_idle_age(timing.every * 3).build();
        key.knows([n].into_iter().chain(known.members.keys().copied()));
        Ok(Self { n, url, key, start: crate::new_token(n.into()), timing, agent: config.into(), known: Mutex::new(known), homes: Mutex::default(), now: watch::channel(0).0 })
    }

    pub(crate) fn number(&self) -> u8 {
        self.n
    }

    pub(crate) fn numbers(&self) -> Vec<u8> {
        self.known.lock().unwrap().members.keys().copied().collect()
    }

    /// The others hear of it at once.
    pub(crate) fn tell(&self) {
        self.now.send_modify(|n| *n += 1);
    }

    fn size(&self) -> usize {
        self.known.lock().unwrap().members.len() + 1
    }
}

/// `https://host`, with nothing after the host.
fn address(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let host = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    (!host.is_empty() && !host.contains(['/', '?', '#', '@', ' ', '"', '<', '>'])).then(|| url.to_ascii_lowercase())
}

impl Known {
    /// Server `n` keeps these for us.
    fn kept_there(&mut self, n: u8) {
        let now = Instant::now();
        let rooms = self.members.get(&n).into_iter().flat_map(|m| m.keeps.keys().cloned());
        self.away.extend(rooms.map(|r| (r, now)).collect::<Vec<_>>());
    }

    /// Whether most of the group does not see `n`; of two servers, whether we do not.
    fn gone(&self, n: u8) -> bool {
        let Some(m) = self.members.get(&n) else { return true };
        let us = !m.up && m.misses >= MISSES;
        // (One taken out of use has no say: it may be gone for good.)
        let all = self.members.iter().filter(|(k, m)| **k == n || !m.leaving).count() + 1;
        if all == 2 {
            return us;
        }
        let votes = us as usize + self.members.values().filter(|m| m.up && !m.leaving && m.away.contains(&n)).count();
        votes * 2 > all
    }

    /// The servers for `room` after its home, the next first.
    fn order(&self, me: u8, room: &str, home: u8) -> Vec<u8> {
        let mut all: Vec<u8> = self.members.keys().copied().chain([me]).filter(|n| *n != home).collect();
        all.sort_by_key(|n| std::cmp::Reverse((score(room, *n), *n)));
        all
    }

    /// Which server is to keep `room` now; None: none can.
    fn keeper(&self, me: u8, room: &str, home: u8) -> Option<u8> {
        let can = |n: &u8| if *n == me { !self.leaving } else { self.members.get(n).is_some_and(|m| !m.leaving) && !self.gone(*n) };
        if can(&home) { Some(home) } else { self.order(me, room, home).into_iter().find(can) }
    }
}

impl Server {
    /// Makes this server number `n` of a group; `members`: `0=https://a.example,1=https://b.example`,
    /// itself among them. They all have the same secret.
    pub fn set_group(&self, n: u8, members: &str, timing: Timing) -> Result<(), String> {
        let key = self.temp.clone().ok_or("STREAMER_GROUP needs STREAMER_TEMP_SECRET, the same on every server")?;
        let group = Group::new(key, n, members, timing)?;
        self.locks.awaited(!group.known.lock().unwrap().ready);
        println!("server: number {n} of a group of {}", group.size());
        self.group.set(Arc::new(group)).map_err(|_| "it is in a group already")?;
        // Members of all servers may meet in one room: no two of these give the same id.
        self.next_id.store(crate::first_id() * IDS_APART + u64::from(n), Ordering::SeqCst);
        Ok(())
    }

    /// The home of `room`. Those of the apps themselves have none in their name: they are spread.
    fn home(&self, g: &Group, k: &Known, room: &str) -> u8 {
        if service::kind(room).is_some() {
            return k.order(g.n, room, u8::MAX)[0];
        }
        if let Some(home) = self.list.home(room) {
            return home;
        }
        let mut homes = g.homes.lock().unwrap();
        if let Some(home) = homes.get(room) {
            return *home;
        }
        let home = g.key.home(room).or_else(|| temp::decode_open(room).filter(|_| g.key.check_open(room)).map(|o| o.home)).unwrap_or(0);
        if homes.len() >= MAX_HOMES {
            homes.clear();
        }
        homes.insert(room.into(), home);
        home
    }

    /// `occupied`: someone of it is here.
    fn place(&self, g: &Group, k: &Known, room: &str, occupied: bool, tried: &[String]) -> Place {
        if !k.ready || k.moving.contains(room) {
            return Place::Unknown;
        }
        if occupied && !k.leaving {
            return Place::Here;
        }
        let missed = |n: u8| k.members.get(&n).is_some_and(|m| tried.contains(&ws(&m.url)));
        if let Some((n, _)) = k.members.iter().find(|(n, m)| m.up && !m.leaving && m.keeps.contains_key(room) && !missed(**n)) {
            return Place::There(*n);
        }
        let home = self.home(g, k, room);
        match k.keeper(g.n, room, home) {
            None => Place::Here,
            // Who comes here first looks whether the home answers them after all.
            Some(n) if n == g.n => match k.members.get(&home) {
                Some(m) if !m.leaving && !missed(home) => Place::There(home),
                _ => Place::Here,
            },
            Some(n) if missed(n) => Place::Unknown,
            Some(n) => Place::There(n),
        }
    }

    /// Why nobody joins `room` here, if so. `tried`: as in `ClientMsg::Join`.
    pub(crate) fn elsewhere(&self, room: &str, tried: Option<&[String]>) -> Option<ServerMsg> {
        let g = self.group.get()?;
        let occupied = self.rooms.lock().unwrap().peers.values().any(|p| p.room == room);
        let k = g.known.lock().unwrap();
        let error = |m: &str| Some(ServerMsg::Error { message: m.into() });
        if room.chars().count() > protocol::MAX_ROOM_LEN {
            // `join` says so. Nothing is kept of a name that long.
            return None;
        }
        let Some(tried) = tried else {
            // It would not find the room elsewhere, so the room comes to it (`Hello::claims`).
            return if !k.ready || k.moving.contains(room) { error(temp::STARTING) } else if k.leaving { error(protocol::LEAVING) } else { None };
        };
        match self.place(g, &k, room, occupied, tried) {
            Place::Here => None,
            Place::There(n) => Some(ServerMsg::Moved { to: ws(&k.members[&n].url) }),
            Place::Unknown => error(temp::STARTING),
        }
    }

    /// `Welcome::others` for `room`.
    pub(crate) fn others(&self, room: &str) -> Vec<String> {
        let Some(g) = self.group.get() else { return vec![] };
        let k = g.known.lock().unwrap();
        let home = self.home(g, &k, room);
        [home].into_iter().chain(k.order(g.n, room, home)).filter_map(|n| k.members.get(&n)).filter(|m| m.up && !m.leaving).take(OTHERS).map(|m| ws(&m.url)).collect()
    }

    /// Someone is in `room`, which is here now.
    pub(crate) fn note_guest(&self, room: &str) {
        let Some(g) = self.group.get() else { return };
        let mut k = g.known.lock().unwrap();
        if self.home(g, &k, room) != g.n {
            k.guests.entry(room.into()).or_insert_with(Instant::now);
        }
    }

    /// Whether `room` came to us from a server that may have gone without giving its places away.
    pub(crate) fn took_over(&self, room: &str) -> bool {
        let Some(g) = self.group.get() else { return false };
        let k = g.known.lock().unwrap();
        let lately = |t: &Instant| t.elapsed() < self.cfg.restore_for;
        k.away.get(room).is_some_and(lately) || k.guests.get(room).map_or_else(|| self.home(g, &k, room) != g.n, lately)
    }

    /// Another server gives us `rooms`: until now it had them.
    pub(crate) fn given(&self, rooms: &HashSet<String>) {
        if let Some(g) = self.group.get() {
            let now = Instant::now();
            g.known.lock().unwrap().away.extend(rooms.iter().map(|r| (r.clone(), now)));
        }
    }

    /// When another server last had `room`, as far as we know: whom we let go before that may have
    /// had a place there since.
    pub(crate) fn was_away(&self, room: &str) -> Option<Instant> {
        self.group.get()?.known.lock().unwrap().away.get(room).copied()
    }

    /// The number a new room's code gets: ours, or the least busy server's when we are busy.
    pub(crate) fn home_for_new(&self) -> u8 {
        let Some(g) = self.group.get() else { return 0 };
        let k = g.known.lock().unwrap();
        if !k.busy && !k.leaving {
            return g.n;
        }
        k.members.iter().filter(|(_, m)| m.up && !m.busy && !m.leaving).min_by_key(|(n, m)| (m.load, **n)).map_or(g.n, |(n, _)| *n)
    }

    /// Rooms with someone in them, and whether one of these has an app that goes nowhere else.
    pub(crate) fn occupied(&self) -> HashMap<String, bool> {
        let rooms = self.rooms.lock().unwrap();
        let mut all = HashMap::new();
        for p in rooms.peers.values() {
            *all.entry(p.room.clone()).or_insert(false) |= !p.tx.follows.load(Ordering::Relaxed);
        }
        all
    }

    fn hello(&self, g: &Group, to: u8, question: bool) -> Option<Hello> {
        let here = self.occupied();
        // Places kept for those whose connection broke claim nothing: a server that hung for a while has
        // only these, and their people went on elsewhere.
        let live: HashSet<String> = self.rooms.lock().unwrap().peers.values().filter(|p| !p.away).map(|p| p.room.clone()).collect();
        let k = g.known.lock().unwrap();
        let m = k.members.get(&to)?;
        let seen = m.has.clone().filter(|h| h.start == g.start).unwrap_or_default();
        // A question goes to an address that may be somebody else's by now.
        let tell = !question || m.ours;
        let (list, at_list) = if tell { self.list.since(seen.list) } else { Default::default() };
        let (locks, at_locks) = if tell { self.locks.since(seen.locks) } else { Default::default() };
        let mut keeps = HashMap::new();
        let mut claims = vec![];
        for (room, stays) in here.iter().filter(|_| tell) {
            match m.keeps.get(room) {
                Some(true) => {}
                Some(false) if live.contains(room) => claims.push(room.clone()),
                Some(false) => {}
                None if k.keeper(g.n, room, self.home(g, &k, room)) == Some(to) || *stays && self.home(g, &k, room) != g.n => drop(keeps.insert(room.clone(), *stays)),
                None => {}
            }
        }
        Some(Hello {
            from: g.n,
            url: g.url.clone(),
            start: g.start.clone(),
            members: k.members.iter().filter(|(_, m)| m.up).map(|(n, m)| (*n, m.url.clone())).chain([(g.n, g.url.clone())]).collect(),
            away: k.members.iter().filter(|(_, m)| !m.up && m.misses >= MISSES).map(|(n, _)| *n).collect(),
            leaving: k.leaving,
            busy: k.busy,
            load: k.load,
            here: Have { start: g.start.clone(), list: at_list, locks: at_locks },
            have: m.have.clone(),
            list,
            locks,
            keeps,
            claims,
        })
    }

    /// Takes in what `h` says. True: the others are to hear of something.
    fn take_hello(self: &Arc<Self>, g: &Arc<Group>, h: Hello, answer: bool) -> bool {
        let here = self.occupied();
        let mut news = false;
        let mut new = vec![];
        {
            let mut k = g.known.lock().unwrap();
            for (n, url) in h.members {
                if n != g.n && n <= MAX_NUMBER && !k.members.contains_key(&n) {
                    let Some(url) = address(&url) else { continue };
                    println!("server: group: server {n} is new, at {url}");
                    k.members.insert(n, Member::new(url));
                    new.push(n);
                }
            }
            let Some(m) = k.members.get_mut(&h.from) else { return false };
            if let Some(url) = address(&h.url).filter(|u| *u != m.url) {
                println!("server: group: server {} is at {url} now", h.from);
                (m.url, m.ours) = (url, false);
            }
            if m.start != h.start {
                (m.start, m.since, m.have, m.has) = (h.start.clone(), Instant::now(), None, None);
            }
            news |= m.leaving != h.leaving;
            (m.away, m.leaving, m.busy, m.load, m.has) = (h.away, h.leaving, h.busy, h.load, h.have.filter(|x| x.start == g.start));
            (m.keeps, m.have) = (h.keeps, Some(h.here));
            m.ours |= answer;
            // What must stay where it is comes together there.
            let gives: Vec<String> = m.keeps.iter().filter(|(room, stays)| **stays && here.contains_key(*room)).map(|(room, _)| room.clone()).chain(h.claims).collect();
            for room in gives {
                if here.get(&room) == Some(&false) {
                    k.claimed.insert(room, h.from);
                }
            }
            if !new.is_empty() {
                // Codes of its rooms were taken for others until now.
                g.key.knows([g.n].into_iter().chain(k.members.keys().copied()));
                g.homes.lock().unwrap().clear();
            }
            k.kept_there(h.from);
        }
        let sent = self.list.take_from_group(h.list);
        // (So that who joins by another server goes to where its people still are.)
        news |= !sent.is_empty();
        g.known.lock().unwrap().sent.extend(sent.into_iter().map(|room| (room, Instant::now())));
        self.locks.take_from_group(h.locks);
        self.end_closed();
        for n in new {
            tokio::spawn(Self::keep_member(Arc::downgrade(self), n));
        }
        news
    }

    /// Asks server `n` how it is, for as long as this one runs.
    async fn keep_member(server: Weak<Self>, n: u8) {
        let Some(mut now) = server.upgrade().and_then(|s| s.group.get().map(|g| g.now.subscribe())) else { return };
        loop {
            let Some(me) = server.upgrade() else { return };
            let Some(g) = me.group.get().cloned() else { return };
            now.borrow_and_update();
            // The next process at this address speaks for this server.
            let wait = if me.stopping() { g.timing.every } else { me.ask(&g, n).await };
            drop((me, g));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                r = now.changed() => {
                    if r.is_err() {
                        return;
                    }
                    // Several changes at once go together.
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    /// One question to `n`; how long until the next.
    async fn ask(self: &Arc<Self>, g: &Arc<Group>, n: u8) -> Duration {
        let Some((hello, url)) = self.hello(g, n, true).zip(g.known.lock().unwrap().members.get(&n).map(|m| m.url.clone())) else { return g.timing.every };
        let body = serde_json::to_vec(&hello).expect("serializable");
        let got = match g.post(n, &url, "", body).await {
            Ok(b) => serde_json::from_slice::<Hello>(&b).map_err(|e| e.to_string()).and_then(|h| if h.from == n { Ok(h) } else { Err(format!("server {} answers there", h.from)) }),
            Err(e) => Err(e),
        };
        let (came, first, moved) = {
            let mut k = g.known.lock().unwrap();
            let Some(m) = k.members.get_mut(&n) else { return g.timing.every };
            let was = (m.up, m.misses >= MISSES);
            let first = !m.ours;
            match &got {
                Ok(_) => {
                    if !m.up {
                        m.since = Instant::now();
                        println!("server: group: server {n} is there");
                    }
                    (m.up, m.misses) = (true, 0);
                }
                Err(e) => {
                    m.misses += 1;
                    if m.misses == MISSES {
                        eprintln!("server: group: server {n} does not answer: {e}");
                        m.up = false;
                        m.keeps.clear();
                    }
                }
            }
            let said = (m.up, first, was != (m.up, m.misses >= MISSES));
            if !said.0 {
                // What goes there from now on waits until it was up for a while (`settle`).
                k.sent.retain(|room, _| self.list.home(room) != Some(n));
            }
            said
        };
        let news = got.is_ok_and(|h| self.take_hello(g, h, true));
        if moved || news {
            g.tell();
        }
        if first && came {
            // Now that it is known to be ours, it gets the rest.
            return Duration::ZERO;
        }
        let here = self.occupied();
        // (A room with people on both: it hears so with the next question.)
        let soon = g.known.lock().unwrap().members.get(&n).is_some_and(|m| (1..MISSES).contains(&m.misses) || m.keeps.iter().any(|(room, stays)| !stays && here.contains_key(room)));
        if soon { ASK_AGAIN.min(g.timing.every) } else { g.timing.every }
    }

    /// The group's work, for as long as this server runs.
    pub(crate) async fn keep_group(server: Weak<Self>) {
        let Some(g) = server.upgrade().and_then(|s| s.group.get().cloned()) else { return };
        for n in g.numbers() {
            tokio::spawn(Self::keep_member(server.clone(), n));
        }
        // So that a server that does not answer at all holds this one up no longer than once.
        let begun = Instant::now();
        const TICK: Duration = Duration::from_millis(500);
        loop {
            let slept = Instant::now();
            tokio::time::sleep(TICK).await;
            let late = slept.elapsed().saturating_sub(TICK).as_millis() as u32;
            let Some(me) = server.upgrade() else { return };
            let load = (me.connections.load(Ordering::SeqCst) * 100 / me.cfg.max_connections.max(1)).max(me.lines.load(Ordering::SeqCst) * 100 / me.cfg.max_lines.max(1)) as u32;
            let (ready, changed) = {
                let mut k = g.known.lock().unwrap();
                let was = (k.ready, k.busy);
                k.ready |= begun.elapsed() > g.timing.within + TICK || k.members.values().all(|m| m.ours || m.misses > 0);
                k.load = load;
                k.late_ms = (k.late_ms * 7 + late) / 8;
                k.busy = if k.busy { load >= BUSY.1 || k.late_ms >= LATE.1 } else { load >= BUSY.0 || k.late_ms >= LATE.0 };
                (k.ready && !was.0, k.busy != was.1)
            };
            if ready {
                me.locks.awaited(false);
                let up = g.known.lock().unwrap().members.values().filter(|m| m.up).count() + 1;
                println!("server: group: ready, {up} of {} servers here", g.size());
            }
            if changed {
                g.tell();
            }
            me.settle(&g).await;
        }
    }

    /// Gives away the rooms that are not to be here.
    async fn settle(self: &Arc<Self>, g: &Arc<Group>) {
        let here = self.occupied();
        let mut to: BTreeMap<u8, Vec<String>> = BTreeMap::new();
        {
            let mut k = g.known.lock().unwrap();
            let had = k.guests.len();
            k.guests.retain(|room, _| here.contains_key(room));
            if k.guests.len() < had {
                // Else its home still sends people here.
                g.tell();
            }
            k.away.retain(|_, t| t.elapsed() < self.cfg.restore_for);
            let claimed = std::mem::take(&mut k.claimed);
            k.sent.retain(|room, t| here.contains_key(room) || t.elapsed() < self.cfg.restore_for);
            if !k.ready || self.stopping() {
                return;
            }
            for (room, stays) in here {
                let home = self.home(g, &k, &room);
                if home == g.n || !k.members.get(&home).is_some_and(|m| m.up) {
                    // It is there, or waits like any other.
                    k.sent.remove(&room);
                }
                if home != g.n {
                    k.guests.entry(room.clone()).or_insert_with(Instant::now);
                }
                let is_up = |n: &u8| k.members.get(n).is_some_and(|m| m.up);
                let next = match claimed.get(&room) {
                    Some(n) if is_up(n) => Some(*n),
                    _ => k.keeper(g.n, &room, home).filter(|n| *n != g.n && is_up(n)).filter(|n| {
                        let rested = k.guests.get(&room).is_none_or(|t| t.elapsed() >= g.timing.stable);
                        k.leaving || !stays && *n == home && k.sent.contains_key(&room) || !stays && rested && k.members[n].since.elapsed() >= g.timing.stable
                    }),
                };
                if let Some(n) = next {
                    to.entry(n).or_default().push(room);
                }
            }
            k.moving.extend(to.values().flatten().cloned());
        }
        let work: Vec<_> = to
            .into_iter()
            .map(|(n, rooms)| {
                let (me, g) = (self.clone(), g.clone());
                tokio::spawn(async move { me.move_rooms(&g, n, rooms).await })
            })
            .collect();
        for w in work {
            let _ = w.await;
        }
    }

    /// Gives `rooms` with everyone in them to server `n`, and tells them where it is.
    async fn move_rooms(self: &Arc<Self>, g: &Arc<Group>, n: u8, rooms: Vec<String>) {
        let url = g.known.lock().unwrap().members.get(&n).map(|m| m.url.clone());
        let mut rooms: HashSet<String> = rooms.into_iter().collect();
        // What the other has, by room.
        let mut given: HashMap<String, Vec<crate::handoff::Place>> = HashMap::new();
        let mut round = 0;
        let mut left = rooms.clone();
        let done = loop {
            let Some(url) = &url else { break false };
            let places = {
                let mut all = self.rooms.lock().unwrap();
                let now = all.places(&self.me.name, Some(&left)).by_room();
                // Those where nothing changed while the last ones were on their way. In the end the
                // others too: in a busy room something always does.
                let to = ws(url);
                let mut people = 0;
                let go: Vec<String> = left.iter().filter(|r| round > 0 && (round >= MOVE_ROUNDS || given.get(*r).map(Vec::as_slice).unwrap_or_default() == now.get(*r).map(Vec::as_slice).unwrap_or_default())).cloned().collect();
                for room in &go {
                    left.remove(room);
                    for p in now.get(room).into_iter().flatten() {
                        let Some(p) = all.peers.remove(&p.info.id) else { continue };
                        people += 1;
                        p.tx.send(if p.tx.follows.load(Ordering::Relaxed) { ServerMsg::Moved { to: to.clone() } } else { ServerMsg::Error { message: protocol::LEAVING.into() } });
                    }
                    all.titles.remove(room);
                }
                if !go.is_empty() {
                    println!("server: group: gave {} rooms with {people} people to server {n}", go.len());
                }
                if left.is_empty() {
                    break true;
                }
                all.places(&self.me.name, Some(&left))
            };
            round += 1;
            let (key, to) = (g.key.clone(), url.clone());
            let gave = tokio::task::spawn_blocking(move || crate::handoff::give(&format!("{to}/handoff"), &key, &places).map(|()| places)).await;
            match gave.unwrap_or_else(|_| Err("the request broke".into())) {
                Ok(places) => given = places.by_room(),
                Err(e) => {
                    eprintln!("server: group: server {n} did not take {} rooms: {e}", left.len());
                    break false;
                }
            }
        };
        let mut k = g.known.lock().unwrap();
        k.moving.retain(|r| !rooms.contains(r));
        rooms.retain(|r| done || !left.contains(r));
        k.guests.retain(|r, _| !rooms.contains(r));
        // Who asks here before its next word is sent there already.
        if let Some(m) = k.members.get_mut(&n) {
            m.keeps.extend(rooms.into_iter().map(|r| (r, false)));
            k.kept_there(n);
        }
        // Else the other still sends people here for these.
        g.tell();
    }

    /// Until the others have the changes made so far, or `TOLD_WITHIN` is over: whoever hears "done"
    /// has it everywhere, also when this server dies the next moment.
    pub(crate) async fn told(&self) {
        let Some(g) = self.group.get() else { return };
        let (list, locks) = (self.list.since(u64::MAX).1, self.locks.since(u64::MAX).1);
        let until = Instant::now() + TOLD_WITHIN;
        let all_have = || g.known.lock().unwrap().members.values().filter(|m| m.up && m.ours).all(|m| m.has.as_ref().is_some_and(|h| h.start == g.start && h.list >= list && h.locks >= locks));
        while !all_have() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Whether this server is being taken out of use: its rooms go to the others at once, and new ones
    /// do not come. False: they come back in time.
    fn set_out(self: &Arc<Self>, g: &Group, on: bool) {
        g.known.lock().unwrap().leaving = on;
        println!("server: group: {}", if on { "leaving, the rooms go to the others" } else { "staying" });
        g.tell();
    }

    /// Before the process ends: every room goes to another server, within `within`. False: some did not.
    pub async fn leave_group(self: &Arc<Self>, within: Duration) -> bool {
        let Some(g) = self.group.get() else { return false };
        // (Nobody took the places over (`hand_over`): this process speaks for the server again.)
        self.go_on();
        self.set_out(g, true);
        let until = Instant::now() + within;
        while Instant::now() < until {
            if self.peer_count() == 0 {
                // The last word of it, for those who come from now on.
                tokio::time::sleep(Duration::from_millis(300)).await;
                return true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        false
    }

    /// Asks every other server for what its owner's page shows.
    pub(crate) async fn far(self: &Arc<Self>) -> BTreeMap<u8, Seen> {
        let Some(g) = self.group.get() else { return BTreeMap::new() };
        let up: Vec<(u8, String)> = g.known.lock().unwrap().members.iter().filter(|(_, m)| m.up).map(|(n, m)| (*n, m.url.clone())).collect();
        let asked: Vec<_> = up
            .into_iter()
            .map(|(n, url)| {
                let g = g.clone();
                tokio::spawn(async move { Some((n, serde_json::from_slice(&g.post(n, &url, "/seen", vec![]).await.ok()?).ok()?)) })
            })
            .collect();
        let mut all = BTreeMap::new();
        for a in asked {
            if let Ok(Some((n, seen))) = a.await {
                all.insert(n, seen);
            }
        }
        all
    }

    /// The servers of the group for the owner's page.
    pub(crate) fn servers(&self, far: &BTreeMap<u8, Seen>, here: usize) -> Option<serde_json::Value> {
        use serde_json::json;
        let g = self.group.get()?;
        let k = g.known.lock().unwrap();
        let mut all: BTreeMap<u8, serde_json::Value> = k.members.iter().map(|(n, m)| (*n, json!({ "n": n, "url": m.url, "up": m.up, "leaving": m.leaving, "busy": m.busy, "load": m.load, "people": far.get(n).map(|s| s.people.values().sum::<usize>()) }))).collect();
        all.insert(g.n, json!({ "n": g.n, "url": g.url, "up": true, "here": true, "leaving": k.leaving, "busy": k.busy, "load": k.load, "people": here }));
        Some(all.into_values().collect())
    }

    /// The owner gives `room` another home, server `n`. It goes there with everyone in it, as soon
    /// as nobody of it has an app that would stay behind. False: the list is full.
    pub(crate) fn move_home(&self, room: &str, n: u8) -> Result<bool, &'static str> {
        let g = self.group.get().ok_or("no group here")?;
        let mut k = g.known.lock().unwrap();
        let works = if n == g.n { !k.leaving } else { k.members.get(&n).is_some_and(|m| m.up && !m.leaving) };
        if !works {
            return Err("no such server");
        }
        if self.home(g, &k, room) == n {
            return Ok(true);
        }
        let done = self.list.change(room, |r| r.home = Some(n));
        if done {
            k.sent.insert(room.into(), Instant::now());
        }
        Ok(done)
    }

    /// The home of `room` for the owner's page; None: no group here.
    pub(crate) fn home_of(&self, room: &str) -> Option<u8> {
        let g = self.group.get()?;
        let k = g.known.lock().unwrap();
        Some(self.home(g, &k, room))
    }

    /// This server's number in its group.
    pub(crate) fn number(&self) -> Option<u8> {
        self.group.get().map(|g| g.n)
    }

    /// The owner takes server `n` out of use, or back.
    pub(crate) async fn set_leaving(self: &Arc<Self>, n: u8, on: bool) -> Result<(), &'static str> {
        let g = self.group.get().ok_or("no group here")?;
        if n == g.n {
            self.set_out(g, on);
            return Ok(());
        }
        let url = g.known.lock().unwrap().members.get(&n).map(|m| m.url.clone()).ok_or("no such server")?;
        g.post(n, &url, if on { "/leave" } else { "/stay" }, vec![]).await.map_err(|_| "that server does not answer")?;
        if let Some(m) = g.known.lock().unwrap().members.get_mut(&n) {
            m.leaving = on;
        }
        Ok(())
    }
}

/// What a server tells another of its rooms, for the owner's page.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Seen {
    pub people: HashMap<String, usize>,
    pub titles: HashMap<String, String>,
    /// Rooms made elsewhere (`list`).
    pub seen: HashSet<String>,
    /// Rooms that stay there for now: someone's app goes nowhere else.
    #[serde(default)]
    pub stay: HashSet<String>,
}

impl Group {
    fn head<'a>(at: &'a str, to: &'a str, what: &'a str) -> [&'a [u8]; 6] {
        [b"group:", at.as_bytes(), b":", to.as_bytes(), b":", what.as_bytes()]
    }

    /// Asks server `n` at `url`; its answer, if it is really its.
    async fn post(self: &Arc<Self>, n: u8, url: &str, what: &'static str, body: Vec<u8>) -> Result<Vec<u8>, String> {
        let (g, url) = (self.clone(), format!("{url}/group{what}"));
        tokio::task::spawn_blocking(move || {
            let (at, to) = (temp::now().to_string(), n.to_string());
            let head = Self::head(&at, &to, what);
            let whole = g.key.sign(&[&head[..], &[b":", &body]].concat());
            let r = g.agent.post(&url).header("Authorization", format!("{at} {} {whole}", g.key.sign(&head))).header("Content-Type", "application/json").send(&body[..]);
            // (An error of the request names the address: the owner's log only.)
            let mut r = r.map_err(|e| e.to_string())?;
            if r.status().as_u16() != 200 {
                return Err(format!("answered {}", r.status()));
            }
            let signed = r.headers().get(SIGNED).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            let answer = r.body_mut().with_config().limit(MAX_BODY as u64).read_to_vec().map_err(|e| e.to_string())?;
            if g.key.signed(&[b"group-answer:", whole.as_bytes(), b":", &answer], &signed) { Ok(answer) } else { Err("another secret there, or no server of ours".into()) }
        })
        .await
        .unwrap_or_else(|_| Err("the request broke".into()))
    }

    /// `f`'s answer to a question of a server of ours; anyone else gets none.
    fn answer(&self, headers: &HeaderMap, what: &str, body: &[u8], f: impl FnOnce() -> Option<Vec<u8>>) -> Response {
        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
        let mut parts = auth.split(' ');
        let (Some(at), Some(first), Some(whole)) = (parts.next(), parts.next(), parts.next()) else { return StatusCode::FORBIDDEN.into_response() };
        let to = self.n.to_string();
        let head = Self::head(at, &to, what);
        let fresh = at.parse::<u64>().is_ok_and(|t| temp::now().abs_diff(t) <= VALID_FOR);
        if !fresh || !self.key.signed(&head, first) || !self.key.signed(&[&head[..], &[b":", body]].concat(), whole) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Some(answer) = f() else { return StatusCode::BAD_REQUEST.into_response() };
        let signed = self.key.sign(&[b"group-answer:", whole.as_bytes(), b":", &answer]);
        ([(SIGNED, signed)], answer).into_response()
    }
}

/// Known by its first header before anything of the body is read.
async fn ours(State(server): State<Arc<Server>>, request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let known = server.group.get().is_some_and(|g| {
        let auth = request.headers().get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
        let mut parts = auth.split(' ');
        let (at, first) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        let what = request.uri().path().strip_prefix("/group").unwrap_or_default();
        g.key.signed(&Group::head(at, &g.n.to_string(), what), first)
    });
    if known { next.run(request).await } else { StatusCode::FORBIDDEN.into_response() }
}

pub(crate) fn routes(server: &Arc<Server>) -> Router<Arc<Server>> {
    Router::new()
        .route("/group", post(hello))
        .route("/group/seen", post(seen))
        .route("/group/leave", post(|s, h, b| leaving(s, h, b, true)))
        .route("/group/stay", post(|s, h, b| leaving(s, h, b, false)))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::from_fn_with_state(server.clone(), ours))
}

async fn hello(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(g) = server.group.get() else { return StatusCode::NOT_FOUND.into_response() };
    if server.stopping() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    g.answer(&headers, "", &body, || {
        let h = serde_json::from_slice::<Hello>(&body).ok()?;
        let from = h.from;
        if from == g.n {
            // The same number twice: the settings are wrong, and nothing of it is taken.
            eprintln!("server: group: another server has the number {from} too, at {}", h.url);
            return None;
        }
        let back = !g.known.lock().unwrap().members.get(&from).is_some_and(|m| m.up);
        if server.take_hello(g, h, false) || back {
            g.tell();
        }
        serde_json::to_vec(&server.hello(g, from, false)?).ok()
    })
}

async fn seen(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(g) = server.group.get() else { return StatusCode::NOT_FOUND.into_response() };
    g.answer(&headers, "/seen", &body, || serde_json::to_vec(&server.seen_here()).ok())
}

async fn leaving(State(server): State<Arc<Server>>, headers: HeaderMap, body: Bytes, on: bool) -> Response {
    let Some(g) = server.group.get() else { return StatusCode::NOT_FOUND.into_response() };
    g.answer(&headers, if on { "/leave" } else { "/stay" }, &body, || {
        server.set_out(g, on);
        Some(vec![])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nothing_is_kept_of_a_name_too_long_for_a_room() {
        let s = Server::with_temp(crate::Config::default(), TempKey::new(b"test-secret-only-for-these-tests"));
        s.set_group(0, "0=http://127.0.0.1:1", Timing::default()).unwrap();
        let kept = || s.group.get().unwrap().homes.lock().unwrap().len();
        assert!(s.elsewhere(&"x".repeat(100_000), Some(&[])).is_none());
        assert_eq!(kept(), 0);
        assert!(s.elsewhere("K7Q29XMB4TQ1", Some(&[])).is_none());
        assert_eq!(kept(), 1);
    }

    #[tokio::test]
    async fn a_busy_server_makes_new_rooms_on_the_least_busy_one() {
        let s = Server::with_temp(crate::Config::default(), TempKey::new(b"test-secret-only-for-these-tests"));
        s.set_group(0, "0=http://127.0.0.1:1,1=http://127.0.0.1:2,2=http://127.0.0.1:3,3=http://127.0.0.1:4", Timing::default()).unwrap();
        let set = |f: &dyn Fn(&mut Known)| f(&mut s.group.get().unwrap().known.lock().unwrap());
        set(&|k| for (n, load) in [(1, 50), (2, 30), (3, 0)] {
            let m = k.members.get_mut(&n).unwrap();
            (m.up, m.load, m.leaving) = (true, load, n == 3);
        });
        assert_eq!(s.home_for_new(), 0);
        set(&|k| k.busy = true);
        assert_eq!(s.home_for_new(), 2);
        set(&|k| k.members.get_mut(&2).unwrap().busy = true);
        assert_eq!(s.home_for_new(), 1);
    }

    /// The short id of an owner's code would let whoever makes rooms collect those of others.
    #[tokio::test]
    async fn a_room_anyone_makes_in_a_group_has_a_long_id_and_a_home() {
        let key = TempKey::new(b"test-secret-only-for-these-tests").unwrap();
        let s = Server::with_temp(crate::Config::default(), Some(key.clone()));
        s.set_group(3, "3=http://127.0.0.1:1,5=http://127.0.0.1:2", Timing::default()).unwrap();
        let Ok(ServerMsg::Created { room, .. }) = s.create(&crate::Place { who: None, ours: true, _held: None }, &mut None, None, false) else { panic!() };
        assert!(key.check(&room).is_none() && key.check_open(&room));
        assert_eq!(s.temp_ends(&room), Ok(None), "nobody could join it");
        let g = s.group.get().unwrap();
        assert_eq!(s.home(g, &g.known.lock().unwrap(), &room), 3);
    }
}
