//! The rooms the owner manages on the admin page (`admin`), and where that list is kept.
//!
//! Joining never waits for the store: the server works with its copy in memory, reads the store at
//! the start and writes to it only when something was changed on the page. While the store cannot be
//! reached rooms open as before (signed codes and STREAMER_ALLOWED_ROOMS need no list); the one
//! thing not known after a start then is which rooms were deleted, until the store answers.

use crate::Server;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Rooms the list holds at most, deleted ones too.
pub const MAX_ROOMS: usize = 1000;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// The store takes one write a second to one key.
const BETWEEN_WRITES: Duration = Duration::from_millis(1100);
/// A store that did not answer is asked again after this, then after twice as long each time.
const RETRY: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);
/// A read may be this old (Cloudflare says 60 s or more), so the list is read once more after it.
const READ_AGAIN: Duration = Duration::from_secs(120);
const KEY: &str = "backseat-rooms";
/// As much as Workers KV keeps in one value.
const MAX_VALUE: u64 = 25 * 1024 * 1024;

/// What the owner said of one room.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    #[serde(default)]
    pub name: String,
    /// Deleted: nobody gets in.
    #[serde(default)]
    pub closed: bool,
    /// Made on the page, not only named or deleted there.
    #[serde(default)]
    pub made: bool,
    /// The server of the group the owner moved it to: its home instead of the one in its code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<u8>,
    /// When it was changed (unix milliseconds): of two records of a room the later one holds.
    pub at: u64,
}

pub(crate) type Records = HashMap<String, Record>;

/// Cloudflare Workers KV, one value with the whole list.
#[derive(Clone)]
pub struct Store {
    pub account: String,
    pub namespace: String,
    pub token: String,
    pub api: String,
}

impl Store {
    /// From STREAMER_ADMIN_KV_*; None when none of them is set.
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_vars(&|k| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty()))
    }

    fn from_vars(var: &dyn Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        const NAMES: [&str; 3] = ["STREAMER_ADMIN_KV_ACCOUNT_ID", "STREAMER_ADMIN_KV_NAMESPACE_ID", "STREAMER_ADMIN_KV_TOKEN"];
        let values = NAMES.map(var);
        if values.iter().all(Option::is_none) {
            return Ok(None);
        }
        if let Some(i) = values.iter().position(Option::is_none) {
            return Err(format!("{} is not set", NAMES[i]));
        }
        let [account, namespace, token] = values.map(Option::unwrap);
        Ok(Some(Self { account, namespace, token, api: "https://api.cloudflare.com".into() }))
    }

    fn url(&self, key: &str) -> String {
        let e = crate::percent_encode;
        format!("{}/client/v4/accounts/{}/storage/kv/namespaces/{}/values/{key}", self.api, e(&self.account), e(&self.namespace))
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder().timeout_global(Some(HTTP_TIMEOUT)).http_status_as_error(false).build().into()
    }

    /// What is kept under `key`, None if nothing. Errors name no address: it holds the account's id.
    pub(crate) fn get(&self, key: &str) -> Result<Option<String>, String> {
        let mut r = Self::agent().get(self.url(key)).header("Authorization", format!("Bearer {}", self.token)).call().map_err(|_| UNREACHED)?;
        let status = r.status().as_u16();
        let text = r.body_mut().with_config().limit(MAX_VALUE).read_to_string().map_err(|_| "the store's answer broke off")?;
        match status {
            200 => Ok(Some(text)),
            // Nothing written yet; a namespace that is not there says 404 too.
            404 if !text.contains("namespace not found") => Ok(None),
            s => Err(format!("the store answered {s}")),
        }
    }

    fn read(&self, key: &str) -> Result<Records, String> {
        let Some(text) = self.get(key)? else { return Ok(Records::new()) };
        serde_json::from_str(&text).map_err(|_| "the store holds something else than a list of rooms".into())
    }

    fn write(&self, key: &str, records: &Records) -> Result<(), String> {
        self.put(key, serde_json::to_string(records).map_err(|e| e.to_string())?)
    }

    pub(crate) fn put(&self, key: &str, text: String) -> Result<(), String> {
        let r = Self::agent().put(self.url(key)).header("Authorization", format!("Bearer {}", self.token)).header("Content-Type", "application/octet-stream").send(text).map_err(|_| UNREACHED)?;
        match r.status().as_u16() {
            200 => Ok(()),
            s => Err(format!("the store answered {s}")),
        }
    }
}

/// Each server of a group writes under a key of its own, or they would wipe out each other's changes;
/// number 0 under the one from before groups.
pub(crate) fn key_of(key: &str, n: u8) -> String {
    if n == 0 { key.into() } else { format!("{key}-{n}") }
}

const UNREACHED: &str = "the store cannot be reached";

#[derive(Default)]
struct Kept {
    records: Records,
    /// Rooms made elsewhere (`maketemp`), known since someone joined them. Not stored.
    seen: HashSet<String>,
    /// The store was read: before that nothing is written, or it would lose what it holds.
    read: bool,
    /// Counts changes, and those the store has.
    changes: u64,
    stored: u64,
    failed: Option<String>,
    /// For the other servers (`group`).
    marks: crate::group::Marks,
}

impl Kept {
    /// Takes in records from elsewhere, the later one of each room. Whether anything changed.
    fn merge(&mut self, from: Records) -> bool {
        let mut changed = false;
        for (room, r) in from {
            if self.records.get(&room).is_none_or(|mine| r.at > mine.at) {
                self.marks.mark(&room);
                self.records.insert(room, r);
                changed = true;
            }
        }
        changed
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum State {
    /// No store: the list ends with the process.
    None,
    Reading,
    Stored,
    Writing,
    Failed(String),
}

#[derive(Default)]
pub(crate) struct List {
    store: std::sync::OnceLock<Store>,
    kept: Mutex<Kept>,
    changed: tokio::sync::Notify,
}

impl List {
    pub fn set_store(&self, store: Store) {
        let _ = self.store.set(store);
    }

    pub fn store(&self) -> Option<Store> {
        self.store.get().cloned()
    }

    pub fn closed(&self, room: &str) -> bool {
        self.kept.lock().unwrap().records.get(room).is_some_and(|r| r.closed)
    }

    pub fn home(&self, room: &str) -> Option<u8> {
        self.kept.lock().unwrap().records.get(room)?.home
    }

    pub fn see(&self, room: &str) {
        let mut k = self.kept.lock().unwrap();
        if k.seen.len() < MAX_ROOMS && !k.seen.contains(room) {
            k.seen.insert(room.into());
        }
    }

    pub fn all(&self) -> (Records, HashSet<String>) {
        let k = self.kept.lock().unwrap();
        (k.records.clone(), k.seen.clone())
    }

    pub fn state(&self) -> State {
        let k = self.kept.lock().unwrap();
        match &k.failed {
            _ if self.store.get().is_none() => State::None,
            Some(why) => State::Failed(why.clone()),
            None if !k.read => State::Reading,
            None if k.changes > k.stored => State::Writing,
            None => State::Stored,
        }
    }

    /// Changes `room`'s record, a new one if it has none. False: the list is full.
    pub fn change(&self, room: &str, f: impl FnOnce(&mut Record)) -> bool {
        let mut k = self.kept.lock().unwrap();
        // Ended rooms open for nobody, whatever is said of them.
        let now = protocol::temp::now();
        k.records.retain(|code, _| protocol::temp::ends(code).is_none_or(|e| e > now));
        k.seen.retain(|code| protocol::temp::ends(code).is_none_or(|e| e > now));
        if !k.records.contains_key(room) && k.records.len() >= MAX_ROOMS {
            return false;
        }
        let r = k.records.entry(room.into()).or_insert(Record { name: String::new(), closed: false, made: false, home: None, at: 0 });
        f(r);
        r.at = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)).max(r.at + 1);
        k.changes += 1;
        k.marks.mark(room);
        drop(k);
        self.changed.notify_one();
        true
    }

    /// What changed after `seen`, and up to where that is.
    pub fn since(&self, seen: u64) -> (Records, u64) {
        let k = self.kept.lock().unwrap();
        (k.marks.since(&k.records, seen), k.marks.last)
    }

    /// From another server of the group, which writes them to the store itself.
    /// The rooms that got another home by it.
    pub fn take_from_group(&self, records: Records) -> Vec<String> {
        let mut k = self.kept.lock().unwrap();
        let moved = records.iter().filter(|(room, r)| r.home.is_some() && k.records.get(*room).is_none_or(|mine| r.at > mine.at && r.home != mine.home)).map(|(room, _)| room.clone()).collect();
        k.merge(records);
        moved
    }

    /// From the server this one replaces: perhaps newer than what the store gave.
    pub fn take(&self, records: Records, seen: HashSet<String>) {
        let mut k = self.kept.lock().unwrap();
        k.seen.extend(seen);
        if k.merge(records) {
            k.changes += 1;
            self.changed.notify_one();
        }
    }
}

impl Server {
    /// Keeps the list and the store the same.
    pub(crate) async fn keep_list(server: Weak<Self>) {
        let Some(store) = server.upgrade().and_then(|s| s.list.store.get().cloned()) else { return };
        let mut retry = RETRY;
        let mut read_again = Some(tokio::time::Instant::now() + READ_AGAIN);
        loop {
            let Some(me) = server.upgrade() else { return };
            let again = read_again.is_some_and(|t| tokio::time::Instant::now() >= t);
            let done = me.sync_list(&store, again).await;
            if again && done.is_ok() {
                read_again = None;
            }
            {
                let mut k = me.list.kept.lock().unwrap();
                let failed = done.err();
                match (&failed, &k.failed) {
                    (Some(e), was) if was.as_ref() != Some(e) => eprintln!("server: the list of rooms: {e}; rooms go on, tried again"),
                    (None, Some(_)) => println!("server: the list of rooms: the store works again"),
                    _ => {}
                }
                k.failed = failed;
            }
            let failed = me.list.kept.lock().unwrap().failed.is_some();
            if failed {
                // Not sooner for a new change: a used up limit is not to be hammered.
                drop(me);
                tokio::time::sleep(retry).await;
                retry = (retry * 2).min(RETRY_MAX);
                continue;
            }
            retry = RETRY;
            tokio::time::sleep(BETWEEN_WRITES).await;
            let until = read_again.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
            // A change made meanwhile has left its notice.
            let _ = tokio::time::timeout_at(until, me.list.changed.notified()).await;
        }
    }

    async fn sync_list(self: &Arc<Self>, store: &Store, again: bool) -> Result<(), String> {
        const BROKE: &str = "the request broke";
        if again || !self.list.kept.lock().unwrap().read {
            let (s, keys) = (store.clone(), self.store_keys(KEY));
            let got = tokio::task::spawn_blocking(move || keys.iter().map(|k| s.read(k)).collect::<Result<Vec<_>, _>>()).await.map_err(|_| BROKE)??;
            let first = {
                let mut k = self.list.kept.lock().unwrap();
                for records in got {
                    k.merge(records);
                }
                !std::mem::replace(&mut k.read, true)
            };
            if first {
                println!("server: the list of rooms was read");
            }
            self.end_closed();
        }
        let (records, changes) = {
            let k = self.list.kept.lock().unwrap();
            if k.changes == k.stored {
                return Ok(());
            }
            (k.records.clone(), k.changes)
        };
        let (s, key) = (store.clone(), self.store_keys(KEY).remove(0));
        tokio::task::spawn_blocking(move || s.write(&key, &records)).await.map_err(|_| BROKE)??;
        self.list.kept.lock().unwrap().stored = changes;
        Ok(())
    }

    /// The key this server writes under, then those of the others in the group.
    pub(crate) fn store_keys(&self, key: &str) -> Vec<String> {
        let Some(g) = self.group.get() else { return vec![key.into()] };
        [g.number()].into_iter().chain(g.numbers()).map(|n| key_of(key, n)).collect()
    }

    /// Whether the owner deleted `room`. Where any room opens there is no list to hold to.
    pub(crate) fn deleted(&self, room: &str) -> bool {
        self.owner_only.is_some() && self.list.closed(room)
    }

    /// Everyone in a deleted room is told and dropped.
    pub(crate) fn end_closed(&self) {
        let rooms: HashSet<String> = self.rooms.lock().unwrap().peers.values().map(|p| p.room.clone()).collect();
        rooms.iter().filter(|r| self.deleted(r)).for_each(|r| self.end_room(r));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_later_record_holds() {
        let r = |name: &str, at| Record { name: name.into(), closed: false, made: true, home: None, at };
        let mut k = Kept::default();
        assert!(k.merge([("A".into(), r("one", 5))].into()));
        assert!(!k.merge([("A".into(), r("old", 4))].into()));
        assert!(!k.merge([("A".into(), r("same time", 5))].into()));
        assert!(k.merge([("A".into(), r("two", 6)), ("B".into(), r("b", 1))].into()));
        assert_eq!((k.records["A"].name.as_str(), k.records.len()), ("two", 2));
    }

    #[test]
    fn a_missing_variable_is_named() {
        let of = |set: &'static [&'static str]| Store::from_vars(&move |k| set.contains(&k).then(|| "x".to_string()));
        assert!(of(&[]).unwrap().is_none());
        assert_eq!(of(&["STREAMER_ADMIN_KV_ACCOUNT_ID", "STREAMER_ADMIN_KV_TOKEN"]).err().unwrap(), "STREAMER_ADMIN_KV_NAMESPACE_ID is not set");
        assert!(of(&["STREAMER_ADMIN_KV_ACCOUNT_ID", "STREAMER_ADMIN_KV_NAMESPACE_ID", "STREAMER_ADMIN_KV_TOKEN"]).unwrap().is_some());
    }
}
