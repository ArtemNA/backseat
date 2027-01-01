//! Passwords of rooms anyone makes (`open`). A room's code says that it has one (`temp::Open::locked`),
//! so nobody comes in while the password is not known here: it was not set, or was lost with a restart.
//!
//! Kept is a signature of what the app counted from the password (`protocol::make::lock`), made with
//! the server's secret: what the store holds is of no use alone, neither to come in nor to guess at.
//! The store takes 1000 writes a day on the free plan, so they are gathered (`Config::write_locks`).

use crate::list::Store;
use crate::Server;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

/// Rooms with a password kept at most: 2 MB in the store.
pub const MAX_LOCKS: usize = 10_000;
/// Once there are so many, those nobody came to for this long make place; who made one sets it anew.
const UNUSED_DAYS: u32 = 60;
/// Coming in is written down no more often.
const USED_AGAIN_DAYS: u32 = 7;
const KEY: &str = "backseat-locks";
const RETRY: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);
/// A read may be this old (see `list`), so it is done once more after it.
const READ_AGAIN: Duration = Duration::from_secs(120);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Lock {
    /// None: taken off, anyone with the code comes in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    is: Option<String>,
    /// The day (since 1970) somebody came in last, or it was set.
    used: u32,
    /// When it was set (unix milliseconds): of two the later one holds.
    at: u64,
}

pub(crate) type Records = HashMap<String, Lock>;

#[derive(Debug, PartialEq)]
pub(crate) enum Has {
    /// It is not known yet: the store was not read.
    Starting,
    /// No password was set.
    Nothing,
    Off,
    /// `at`: when it was set (unix milliseconds).
    Password { is: String, at: u64 },
}

#[derive(Default)]
struct Kept {
    records: Records,
    read: bool,
    /// Other servers have yet to give theirs (`Server::await_passwords`).
    awaited: bool,
    changes: u64,
    stored: u64,
    /// For the other servers (`group`).
    marks: crate::group::Marks,
}

#[derive(Default)]
pub(crate) struct Locks {
    kept: Mutex<Kept>,
    changed: tokio::sync::Notify,
    /// One write at a time: an older one must not come last.
    writing: tokio::sync::Mutex<()>,
}

fn millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn day() -> u32 {
    (millis() / 86_400_000) as u32
}

impl Kept {
    fn merge(&mut self, from: Records) -> bool {
        let mut changed = false;
        for (room, l) in from {
            if self.records.get(&room).is_none_or(|mine| l.at > mine.at) {
                self.marks.mark(&room);
                self.records.insert(room, l);
                changed = true;
            }
        }
        changed
    }
}

impl Locks {
    /// `store`: whether there is one, to be read first.
    pub fn of(&self, room: &str, store: bool) -> Has {
        let k = self.kept.lock().unwrap();
        match k.records.get(room) {
            Some(Lock { is: Some(is), at, .. }) => Has::Password { is: is.clone(), at: *at },
            Some(_) => Has::Off,
            None if k.awaited || store && !k.read => Has::Starting,
            None => Has::Nothing,
        }
    }

    pub fn awaited(&self, on: bool) {
        self.kept.lock().unwrap().awaited = on;
    }

    /// False: there are too many, all in use.
    pub fn set(&self, room: &str, is: Option<String>) -> bool {
        self.set_on(room, is, day())
    }

    fn set_on(&self, room: &str, is: Option<String>, today: u32) -> bool {
        let mut k = self.kept.lock().unwrap();
        if !k.records.contains_key(room) && k.records.len() >= MAX_LOCKS {
            k.records.retain(|_, l| today.saturating_sub(l.used) < UNUSED_DAYS);
            if k.records.len() >= MAX_LOCKS {
                return false;
            }
        }
        let was = k.records.get(room);
        if was.is_some_and(|l| l.is == is) {
            return true;
        }
        let at = millis().max(was.map_or(0, |l| l.at + 1));
        k.records.insert(room.into(), Lock { is, used: today, at });
        k.marks.mark(room);
        k.changes += 1;
        drop(k);
        self.changed.notify_one();
        true
    }

    /// Somebody came into `room`.
    pub fn used(&self, room: &str) {
        let mut k = self.kept.lock().unwrap();
        let today = day();
        if let Some(l) = k.records.get_mut(room).filter(|l| today.saturating_sub(l.used) >= USED_AGAIN_DAYS) {
            l.used = today;
            k.changes += 1;
            drop(k);
            self.changed.notify_one();
        }
    }

    /// The rooms with one now.
    pub fn locked(&self) -> Vec<String> {
        self.kept.lock().unwrap().records.iter().filter(|(_, l)| l.is.is_some()).map(|(r, _)| r.clone()).collect()
    }

    pub fn all(&self) -> Records {
        self.kept.lock().unwrap().records.clone()
    }

    /// What changed after `seen`, and up to where that is.
    pub fn since(&self, seen: u64) -> (Records, u64) {
        let k = self.kept.lock().unwrap();
        (k.marks.since(&k.records, seen), k.marks.last)
    }

    /// From another server of the group, which writes them to the store itself.
    pub fn take_from_group(&self, records: Records) {
        self.kept.lock().unwrap().merge(records);
    }

    /// From the server this one replaces.
    pub fn take(&self, records: Records) {
        let mut k = self.kept.lock().unwrap();
        if k.merge(records) {
            k.changes += 1;
            drop(k);
            self.changed.notify_one();
        }
    }

    /// `keys`: as `Server::store_keys` gives them.
    async fn read(&self, store: &Store, keys: Vec<String>) -> Result<(), String> {
        let s = store.clone();
        let texts = tokio::task::spawn_blocking(move || keys.iter().map(|k| s.get(k)).collect::<Result<Vec<_>, _>>()).await.map_err(|_| "the request broke")??;
        let mut all = Kept::default();
        for text in texts.into_iter().flatten() {
            all.merge(serde_json::from_str(&text).map_err(|_| "the store holds something else than passwords")?);
        }
        let got = all.records;
        let mut k = self.kept.lock().unwrap();
        k.merge(got.clone());
        k.read = true;
        // Not in it: from the server before, or written over by it.
        if k.records != got {
            k.changes += 1;
        }
        Ok(())
    }

    /// Writes what the store does not have. Before it was read nothing is, or that would be lost.
    async fn write(&self, store: &Store, key: String) -> Result<(), String> {
        let _one = self.writing.lock().await;
        let (records, changes) = {
            let k = self.kept.lock().unwrap();
            if !k.read || k.changes == k.stored {
                return Ok(());
            }
            (k.records.clone(), k.changes)
        };
        let s = store.clone();
        let text = serde_json::to_string(&records).map_err(|e| e.to_string())?;
        tokio::task::spawn_blocking(move || s.put(&key, text)).await.map_err(|_| "the request broke")??;
        self.kept.lock().unwrap().stored = changes;
        Ok(())
    }
}

impl Server {
    /// Keeps the passwords and the store the same.
    pub(crate) async fn keep_locks(server: Weak<Self>) {
        let Some((store, every)) = server.upgrade().filter(|s| s.open.get().is_some()).and_then(|s| Some((s.list.store()?, s.cfg.write_locks))) else { return };
        let mut retry = RETRY;
        let mut read_again = Some(tokio::time::Instant::now() + READ_AGAIN);
        let mut failing = false;
        loop {
            let Some(me) = server.upgrade() else { return };
            let again = read_again.is_some_and(|t| tokio::time::Instant::now() >= t);
            let unread = !me.locks.kept.lock().unwrap().read;
            let mut done = if again || unread { me.locks.read(&store, me.store_keys(KEY)).await } else { Ok(()) };
            if again && done.is_ok() {
                read_again = None;
            }
            if done.is_ok() {
                done = me.locks.write(&store, me.store_keys(KEY).remove(0)).await;
            }
            drop(me);
            if let Err(e) = done {
                if !std::mem::replace(&mut failing, true) {
                    eprintln!("server: the rooms' passwords: {e}; tried again");
                }
                tokio::time::sleep(retry).await;
                retry = (retry * 2).min(RETRY_MAX);
                continue;
            }
            failing = false;
            retry = RETRY;
            tokio::time::sleep(every).await;
            let Some(me) = server.upgrade() else { return };
            let until = read_again.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600));
            // A change made meanwhile has left its notice.
            let _ = tokio::time::timeout_at(until, me.locks.changed.notified()).await;
        }
    }

    /// Before the process ends: what was not written yet.
    pub async fn save_locks(self: &Arc<Self>) {
        let Some(store) = self.list.store() else { return };
        if let Err(e) = self.locks.write(&store, self.store_keys(KEY).remove(0)).await {
            eprintln!("server: the rooms' passwords: {e}; the last ones are not saved");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(l: &Locks, room: &str, what: &str) -> bool {
        matches!(l.of(room, false), Has::Password { is, .. } if is == what)
    }

    #[test]
    fn unused_ones_make_place_and_used_ones_do_not() {
        let l = Locks::default();
        let is = Some("x".to_string());
        (0..MAX_LOCKS).for_each(|i| assert!(l.set_on(&i.to_string(), is.clone(), if i < 10 { 100 } else { 150 })));
        assert!(!l.set_on("new", is.clone(), 159), "nobody's is taken off while it is in use");
        assert!(l.set_on("5", None, 159), "one that is there changes all the same");
        assert!(l.set_on("new", is, 160));
        assert_eq!((l.of("1", false), l.of("5", false)), (Has::Nothing, Has::Off));
        assert!(holds(&l, "50", "x"));
        assert_eq!(l.of("1", true), Has::Starting);
    }

    #[test]
    fn a_password_on_its_way_is_not_called_missing() {
        let l = Locks::default();
        l.awaited(true);
        assert!(l.set("a", Some("1".into())));
        assert!(holds(&l, "a", "1") && l.of("b", false) == Has::Starting);
        l.awaited(false);
        assert_eq!(l.of("b", false), Has::Nothing);
    }

    #[test]
    fn the_later_one_holds() {
        let l = Locks::default();
        assert!(l.set("a", Some("1".into())));
        let first = l.all();
        assert!(l.set("a", Some("2".into())));
        l.take(first);
        assert!(holds(&l, "a", "2"));
    }
}
