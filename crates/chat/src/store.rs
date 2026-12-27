//! Where messages are kept. The engine and the UI see only `ChatStore`; SQLite is one
//! implementation (another, a real database or a server, would be another implementation,
//! with nothing else changed). A message is stored whole, as it was signed.

use crate::model::{FileKey, Message};
use crate::hex;
use crate::push::{Kept, MAX_DEVICES};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

/// One day of a chat, to compare with another member's: how many messages and a hash of
/// their ids.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DaySum {
    pub day: i64,
    pub count: u32,
    pub hash: String,
}

/// Where a room's secret is from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Source {
    /// From a member nothing speaks for but an earlier meeting. One at most, only
    /// while there is no other, and told to no member: whoever has it is known by it. (Our invites
    /// carry it: it is the room's, as far as we know.)
    Heard = 0,
    /// Of an invite opened after we had met people there, or from a member something speaks for.
    Sure = 1,
    /// Made here, or of the invite we came by.
    Own = 2,
}

pub trait ChatStore: Send {
    /// Keeps `m` (already verified); false when it was there, or is cancelled (`cancel`).
    fn add(&mut self, m: &Message) -> Result<bool, String> {
        self.add_new(m, false)
    }
    /// `add`; `unread`: someone else's, not read until `read` says so (or said so before it came).
    fn add_new(&mut self, m: &Message, unread: bool) -> Result<bool, String>;
    /// A chat's messages before `before` (ms; None: up to now), the last `limit` of them,
    /// oldest first.
    fn list(&self, conv: &str, before: Option<i64>, limit: usize) -> Result<Vec<Message>, String>;
    /// The days from `since_day` on that hold messages of `conv`.
    fn days(&self, conv: &str, since_day: i64) -> Result<Vec<DaySum>, String>;
    /// The ids of a chat's messages on one day.
    fn ids_on(&self, conv: &str, day: i64) -> Result<Vec<String>, String>;
    /// The messages with these ids that are here.
    fn get(&self, ids: &[String]) -> Result<Vec<Message>, String>;
    /// Removes messages older than `before_ts` (ms); how many went.
    fn prune(&mut self, before_ts: i64) -> Result<usize, String>;
    /// `by` (a key) has message `id`.
    fn ack(&mut self, id: &str, by: &str) -> Result<(), String>;
    /// How many others have message `id`.
    fn acks(&self, id: &str) -> Result<usize, String>;
    /// `by` has all the messages of `conv` on `day`: the newest of `author`'s not marked so yet.
    fn ack_day(&mut self, conv: &str, day: i64, author: &str, by: &str) -> Result<Option<String>, String> {
        let _ = (conv, day, author, by);
        Ok(None)
    }
    /// `by`, hidden in the room, comes to have message `id`: not to be counted for now
    /// (`Engine::set_hidden`). Before `ack`: one counted already stays so.
    fn quiet(&mut self, id: &str, by: &str) -> Result<(), String>;
    /// `quiet` for what `ack_day` is about to mark.
    fn quiet_day(&mut self, conv: &str, day: i64, author: &str, by: &str) -> Result<(), String>;
    /// How many of `acks` are not to be counted.
    fn quiet_acks(&self, id: &str, me: &str) -> Result<usize, String>;
    /// Whose there are, in any chat.
    fn quiet_keys(&self) -> Result<Vec<String>, String>;
    /// Those of `by` in the chats `convs` count from now on: the messages it is about.
    fn unquiet(&mut self, by: &str, convs: &[String]) -> Result<Vec<String>, String>;
    /// Everyone who wrote a kept message, with the name on their last one: (key, name).
    fn authors(&self) -> Result<Vec<(String, String)>, String> {
        Ok(vec![])
    }
    /// Every chat that holds messages, with its last message's time, newest first.
    fn convs(&self) -> Result<Vec<(String, i64)>, String>;
    /// The message a file was shared with. Another owner's file with the same id is another file.
    fn file_message(&self, file: &FileKey) -> Result<Option<Message>, String>;
    /// The owner of the file that came first with this id: which one a device of ours older than
    /// 0.6.0-beta.7 means.
    fn first_owner(&self, file_id: &str) -> Result<Option<String>, String>;
    /// Its owner sent two different files under this id (another content, size or name): it is
    /// not downloaded (round 2 of the 0.5 review: the same bytes said again as "cat.png" came by
    /// themselves as a picture).
    fn file_clash(&self, file: &FileKey) -> Result<bool, String>;
    /// Where a file is on this computer (ours, shared; or downloaded here). Not synced.
    fn set_local(&mut self, f: &LocalFile) -> Result<(), String>;
    /// Forgets where a file is (the file itself stays).
    fn drop_local(&mut self, file: &FileKey) -> Result<(), String>;
    /// Tests only: how many files `set_local` keeps.
    #[cfg(test)]
    fn locals(&self) -> Result<usize, String>;
    fn local(&self, file: &FileKey) -> Result<Option<LocalFile>, String>;
    /// The messages that match `q`, newest first, at most `limit`.
    fn search(&self, q: &Search, limit: usize) -> Result<Vec<Message>, String>;
    /// Makes a second way in for reads only that does not wait for this one's writes (each
    /// read through it sees every write done before it). None: there is no such way, reads
    /// go through this one.
    fn reader(&self) -> Option<Reader> {
        None
    }
    /// The ML-DSA public key kept for the member with Ed25519 `key` (hex), if any; empty: they
    /// were seen with a 0.5 link but no layer (0.5: such a member's links must keep both).
    fn pinned_pq(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        let _ = key;
        Ok(None)
    }
    /// Keeps `pq` as `key`'s ML-DSA public key, in place of one kept before (a new key bound by
    /// the same Ed25519 key: the user's call 2026-12-10, "accept and show").
    fn pin_pq(&mut self, key: &str, pq: &[u8]) -> Result<(), String> {
        let _ = (key, pq);
        Ok(())
    }
    /// The keys known proving themselves as `name` in the chat `scope` (a room's): the
    /// same name with another key is someone else, or someone in between (round 6 of the 0.5
    /// review, the user's call: "remember the key by its name").
    /// More than one when the user trusted another (a second PC, two people of one name: round 7).
    fn name_keys(&self, scope: &str, name: &str) -> Result<Vec<String>, String> {
        let _ = (scope, name);
        Ok(vec![])
    }
    /// `name_keys` of every room (a direct connection's own room is none).
    fn name_keys_anywhere(&self, name: &str) -> Result<Vec<String>, String> {
        let _ = name;
        Ok(vec![])
    }
    /// Keeps `key` as one for `name` in `scope` (the first seen, or one the user trusted).
    fn add_name_key(&mut self, scope: &str, name: &str, key: &str) -> Result<(), String> {
        let _ = (scope, name, key);
        Ok(())
    }
    /// Whether `key` is known in `scope`, under whatever name.
    fn knows_key(&self, scope: &str, key: &str) -> Result<bool, String> {
        let _ = (scope, key);
        Ok(false)
    }
    /// The secrets of `room` known here (`secret`), the first one goes into invites.
    fn secrets(&self, room: &str) -> Result<Vec<String>, String> {
        let _ = room;
        Ok(vec![])
    }
    /// The ones of them that are not only `Source::Heard`.
    fn sure_secrets(&self, room: &str) -> Result<Vec<String>, String> {
        let _ = room;
        Ok(vec![])
    }
    /// Drops the one that is only `Source::Heard`.
    fn forget_heard(&mut self, room: &str) -> Result<(), String> {
        let _ = room;
        Ok(())
    }
    /// Keeps these too, as `how` says, and gives all there are then: `secret::MAX_SECRETS` at most
    /// that we are sure of (one kept never gives way: links with it are out).
    fn keep_secrets(&mut self, room: &str, secrets: &[String], how: Source) -> Result<Vec<String>, String> {
        let _ = (room, secrets, how);
        Ok(vec![])
    }
    /// Whether one of the secrets of `room` is `Source::Own`.
    fn has_own_secret(&self, room: &str) -> Result<bool, String> {
        let _ = room;
        Ok(false)
    }
    /// Whether any name is known in `scope`.
    fn knows_anyone(&self, scope: &str) -> Result<bool, String> {
        let _ = scope;
        Ok(false)
    }
    /// The keys whose security code the user compared with their owner.
    fn verified(&self) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    fn set_verified(&mut self, key: &str, on: bool) -> Result<(), String> {
        let _ = (key, on);
        Ok(())
    }
    /// The phones to notify in `room` (a member's told their address there in the kept days):
    /// everyone's, or the ones of the member with `key`.
    fn push_addresses(&self, room: &str, key: Option<&str>) -> Result<Vec<Kept>, String> {
        let _ = (room, key);
        Ok(vec![])
    }
    /// Keeps a phone's address in place of its last one; of a member's phones the
    /// `push::MAX_DEVICES` heard from last.
    fn keep_push(&mut self, room: &str, k: &Kept) -> Result<(), String> {
        let _ = (room, k);
        Ok(())
    }
    /// Lets go of a phone's address in `room`.
    fn drop_push(&mut self, room: &str, key: &str, device: &str) -> Result<(), String> {
        let _ = (room, key, device);
        Ok(())
    }
    /// The service has nobody at `endpoint` any more: it goes from every room.
    fn drop_endpoint(&mut self, key: &str, endpoint: &str) -> Result<(), String> {
        let _ = (key, endpoint);
        Ok(())
    }
    /// How many messages of each chat are not read: (chat, count).
    fn unread(&self) -> Result<Vec<(String, u32)>, String> {
        Ok(vec![])
    }
    /// The ids of those: of one chat, or of all.
    fn unread_ids(&self, conv: Option<&str>) -> Result<Vec<String>, String> {
        let _ = conv;
        Ok(vec![])
    }
    /// These messages are read, also ones that are not here yet; whether one here was not.
    fn read(&mut self, ids: &[String]) -> Result<bool, String> {
        let _ = ids;
        Ok(false)
    }
    /// Which of these are read here (one kept before that was counted is).
    fn read_of(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let _ = ids;
        Ok(vec![])
    }
    /// The last `n` messages of `conv` not by `me` are not read (counted by a version that kept
    /// only their number).
    fn unread_last(&mut self, conv: &str, me: &str, n: usize) -> Result<(), String> {
        let _ = (conv, me, n);
        Ok(())
    }
    /// Takes back message `id` of `me`, unless someone else has it: it is not kept, sent or taken
    /// from anyone any more. One that is not here is only marked so.
    fn cancel(&mut self, id: &str, me: &str) -> Result<Cancel, String> {
        let _ = (id, me);
        Ok(Cancel::NotOurs)
    }
    /// Which of these are taken back.
    fn cancelled(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let _ = ids;
        Ok(vec![])
    }
    /// All that are.
    fn all_cancelled(&self) -> Result<Vec<String>, String> {
        Ok(vec![])
    }
    /// The message taken back as `id`, when it was here.
    fn cancelled_message(&self, id: &str) -> Result<Option<Message>, String> {
        let _ = id;
        Ok(None)
    }
    /// Someone got it after all: it is kept again (given back) or, when it never was here, may come.
    fn restore(&mut self, id: &str) -> Result<Option<Message>, String> {
        let _ = id;
        Ok(None)
    }
    /// A notification with message `id` went to someone's phone: they have seen it.
    fn told(&mut self, id: &str) -> Result<(), String> {
        let _ = id;
        Ok(())
    }
    /// Who has our message `id` besides `me`, and whether a phone was told of it.
    fn reached(&self, id: &str, me: &str) -> Result<(Vec<String>, bool), String> {
        let _ = (id, me);
        Ok((vec![], false))
    }
    /// Keeps `m`, new here, folded: it was passed on by someone else and nothing speaks here for who
    /// wrote it. Not counted, found or listed (`list`) until `unfold`. False: it was here already.
    fn add_folded(&mut self, m: &Message) -> Result<bool, String> {
        self.add(m)
    }
    /// Which of these are folded.
    fn folded(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let _ = ids;
        Ok(vec![])
    }
    /// What the member with `key` wrote in `conv` is a message like any other from now on: the ones
    /// that were folded, oldest first, not read unless they were looked at.
    fn unfold(&mut self, conv: &str, key: &str) -> Result<Vec<Message>, String> {
        let _ = (conv, key);
        Ok(vec![])
    }
    /// As `list`, the folded ones too, each with whether it is.
    fn list_all(&self, conv: &str, before: Option<i64>, limit: usize) -> Result<Vec<(Message, bool)>, String> {
        Ok(self.list(conv, before, limit)?.into_iter().map(|m| (m, false)).collect())
    }
    /// When the first name was kept in `scope` (`add_name_key`): since then we meet people there.
    fn first_met(&self, scope: &str) -> Result<Option<i64>, String> {
        let _ = scope;
        Ok(None)
    }
    /// Whether the member with `key` has message `id`.
    fn acked_by(&self, id: &str, key: &str) -> Result<bool, String> {
        let _ = (id, key);
        Ok(false)
    }
}

/// What came of `ChatStore::cancel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancel {
    /// It was here and is gone.
    Done,
    /// It was not here, or is taken back already.
    Marked,
    /// Someone has it, or was told of it.
    Reached,
    NotOurs,
}

/// Opens a read-only way in to a store (`ChatStore::reader`).
pub type Reader = std::sync::Arc<dyn Fn() -> Result<Box<dyn ChatStore>, String> + Send + Sync>;

/// What a message holds, for search filters (`Search::has`).
pub const HAS_FILE: u8 = 1;
pub const HAS_IMAGE: u8 = 2;
pub const HAS_LINK: u8 = 4;
pub const HAS_CODE: u8 = 8;

/// A search over kept messages. Every part given must match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Search {
    /// Words, each found anywhere in the text or a file's name (any case).
    pub text: String,
    /// Only these chats (empty: any).
    pub convs: Vec<String>,
    /// The author's name starts with this (any case).
    pub from: Option<String>,
    /// All of these (`HAS_*`).
    pub has: u8,
    /// From this time on / before it (ms).
    pub after: Option<i64>,
    pub before: Option<i64>,
}

/// What a search looks through for one message: its text and files' names, lower case.
fn search_body(m: &Message) -> String {
    let mut b = m.text.to_lowercase();
    for f in &m.files {
        b.push('\n');
        b.push_str(&f.name.to_lowercase());
    }
    b
}

/// What a message holds (`HAS_*`).
pub fn has_bits(m: &Message) -> u8 {
    let mut h = 0;
    if !m.files.is_empty() {
        h |= HAS_FILE;
    }
    if m.files.iter().any(|f| f.mime.starts_with("image/")) {
        h |= HAS_IMAGE;
    }
    if m.text.contains("https://") || m.text.contains("http://") || !m.embeds.is_empty() {
        h |= HAS_LINK;
    }
    if m.text.contains('`') {
        h |= HAS_CODE;
    }
    h
}

/// `s` for LIKE, its % _ and \ taken as they are.
fn like(s: &str) -> String {
    let mut o = String::from("%");
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            o.push('\\');
        }
        o.push(c);
    }
    o.push('%');
    o
}

/// A file on this computer that a message refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    pub file: FileKey,
    pub path: std::path::PathBuf,
    pub conv: String,
    pub size: u64,
    /// Shared from here (else downloaded here).
    pub mine: bool,
}

pub fn day_hash(ids: &[String]) -> String {
    let mut v: Vec<&String> = ids.iter().collect();
    v.sort();
    let mut h = Sha256::new();
    for id in v {
        h.update(id.as_bytes());
        h.update(b"\n");
    }
    hex(&h.finalize()[..16])
}

pub struct SqliteStore {
    db: Connection,
    /// The file (None: in memory, or a read-only way in itself).
    path: Option<std::path::PathBuf>,
}

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

/// A copy of the chat store at `src` into a new file `dst` (SQLite's VACUUM INTO: whole and
/// consistent while the app writes to it).
pub fn copy_db(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    let db = Connection::open(src).map_err(e)?;
    db.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
    let _ = std::fs::remove_file(dst);
    db.execute("VACUUM INTO ?1", params![dst.to_string_lossy()]).map_err(e)?;
    Ok(())
}

/// Puts a chat store's file, as its bytes, at `dst` of the browser's memory (`copy_db`'s output,
/// as a profile has it), in place of what is there.
#[cfg(target_arch = "wasm32")]
pub fn load_db(bytes: &[u8], dst: &std::path::Path) -> Result<(), String> {
    let mut db = Connection::open_in_memory().map_err(e)?;
    db.deserialize_read_exact("main", bytes, bytes.len(), true).map_err(e)?;
    let ok: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0)).map_err(e)?;
    if ok != "ok" {
        return Err(format!("damaged: {ok}"));
    }
    db.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0)).map_err(e)?;
    let mut to = Connection::open(dst).map_err(e)?;
    let copy = rusqlite::backup::Backup::new(&db, &mut to).map_err(e)?;
    match copy.step(-1).map_err(e)? {
        rusqlite::backup::StepResult::Done => Ok(()),
        r => Err(format!("not copied: {r:?}")),
    }
}

/// The chat store at `src` of the browser's memory as a file's bytes, to be kept by the page.
#[cfg(target_arch = "wasm32")]
pub fn save_db(src: &std::path::Path) -> Result<Vec<u8>, String> {
    let mut db = Connection::open(src).map_err(e)?;
    let bytes = db.serialize("main").map_err(e)?;
    Ok(bytes.to_vec())
}

/// Whether `path` is a chat store: SQLite, whole, with the messages table.
pub fn check_db(path: &std::path::Path) -> Result<(), String> {
    use rusqlite::OpenFlags;
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(e)?;
    let ok: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0)).map_err(e)?;
    if ok != "ok" {
        return Err(format!("damaged: {ok}"));
    }
    db.query_row("SELECT count(*) FROM messages", [], |r| r.get::<_, i64>(0)).map_err(e)?;
    Ok(())
}

impl SqliteStore {
    pub fn open(path: &std::path::Path) -> Result<Self, String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|x| x.to_string())?;
        }
        let mut db = Connection::open(path).map_err(e)?;
        // Held by another program for a moment, SQLite opens it for reading only: nothing was kept
        // or shown until the next start. Asked again; a file that is really read-only stays so.
        for _ in 0..8 {
            if !db.is_readonly("main").map_err(e)? {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
            db = Connection::open(path).map_err(e)?;
        }
        let mut s = Self::with(db)?;
        s.path = Some(path.to_path_buf());
        Ok(s)
    }

    /// A read-only connection to the file at `path` (WAL: its reads never wait for a write).
    fn open_reader(path: &std::path::Path) -> Result<Self, String> {
        use rusqlite::OpenFlags;
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI).map_err(e)?;
        db.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
        Ok(Self { db, path: None })
    }

    pub fn memory() -> Result<Self, String> {
        Self::with(Connection::open_in_memory().map_err(e)?)
    }

    fn with(db: Connection) -> Result<Self, String> {
        // Several rooms' engines (and a second app instance) may write at once: wait for
        // each other instead of failing.
        db.busy_timeout(std::time::Duration::from_secs(5)).map_err(e)?;
        let tables = "PRAGMA journal_mode=WAL;
             BEGIN;
             CREATE TABLE IF NOT EXISTS messages (id TEXT PRIMARY KEY, conv TEXT NOT NULL, ts INTEGER NOT NULL, day INTEGER NOT NULL, json TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS messages_conv ON messages (conv, day, ts);
             CREATE TABLE IF NOT EXISTS acks (id TEXT NOT NULL, by_key TEXT NOT NULL, PRIMARY KEY (id, by_key));
             CREATE TABLE IF NOT EXISTS quiet (id TEXT NOT NULL, by_key TEXT NOT NULL, PRIMARY KEY (id, by_key));
             CREATE TABLE IF NOT EXISTS files (file_id TEXT PRIMARY KEY, msg_id TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS file_clash (file_id TEXT PRIMARY KEY);
            CREATE TABLE IF NOT EXISTS pq_keys (key TEXT PRIMARY KEY, pq BLOB NOT NULL, since INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS known_names (scope TEXT NOT NULL, name TEXT NOT NULL, key TEXT NOT NULL, since INTEGER NOT NULL, PRIMARY KEY (scope, name, key));
             CREATE TABLE IF NOT EXISTS local_files (file_id TEXT PRIMARY KEY, path TEXT NOT NULL, conv TEXT NOT NULL, size INTEGER NOT NULL, mine INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS search (id TEXT PRIMARY KEY, conv TEXT NOT NULL, ts INTEGER NOT NULL, who TEXT NOT NULL, body TEXT NOT NULL, has INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS search_ts ON search (ts);
             CREATE TABLE IF NOT EXISTS push (room TEXT NOT NULL, key TEXT NOT NULL, device TEXT NOT NULL, address TEXT NOT NULL, since INTEGER NOT NULL, PRIMARY KEY (room, key, device));
             CREATE TABLE IF NOT EXISTS seen (id TEXT PRIMARY KEY, conv TEXT NOT NULL, ts INTEGER NOT NULL, read INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS seen_unread ON seen (conv, id) WHERE read = 0;
             CREATE TABLE IF NOT EXISTS cancelled (id TEXT PRIMARY KEY, ts INTEGER NOT NULL, json TEXT);
             CREATE TABLE IF NOT EXISTS folded (id TEXT PRIMARY KEY, conv TEXT NOT NULL, author TEXT NOT NULL, ts INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS folded_author ON folded (conv, author);
             CREATE TABLE IF NOT EXISTS told (id TEXT PRIMARY KEY, ts INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS room_secrets (n INTEGER PRIMARY KEY, room TEXT NOT NULL, secret TEXT NOT NULL, how INTEGER NOT NULL, UNIQUE (room, secret));
             CREATE TABLE IF NOT EXISTS verified (key TEXT PRIMARY KEY, since INTEGER NOT NULL);
             COMMIT;";
        // The first change to WAL does not wait for others (SQLite gives up at once there): of
        // several rooms on a new profile one got "database is locked" and had no chat.
        // The tables are one write to the disk, not one each: on a slow one the others waited
        // for all of them and gave up. With them there already nothing is written or locked.
        let since = crate::time::Instant::now();
        loop {
            let made = db.execute_batch(tables);
            if made.is_err() && !db.is_autocommit() {
                db.execute_batch("ROLLBACK").map_err(e)?;
            }
            match made {
                Err(x) if x.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) && since.elapsed().as_secs() < 5 => std::thread::sleep(std::time::Duration::from_millis(20)),
                r => break r.map_err(e)?,
            }
        }
        let mut s = Self { db, path: None };
        s.index_missing()?;
        s.claim_missing()?;
        Ok(s)
    }
}

impl SqliteStore {
    /// Messages kept before search came (0.2): into the search table, once.
    fn index_missing(&mut self) -> Result<(), String> {
        let missing: Vec<Message> = {
            let mut st = self.db.prepare("SELECT json FROM messages WHERE id NOT IN (SELECT id FROM search)").map_err(e)?;
            let rows = st.query_map([], |r| r.get::<_, String>(0)).map_err(e)?;
            rows.filter_map(|r| r.ok()).filter_map(parse).collect()
        };
        if missing.is_empty() {
            return Ok(());
        }
        let tx = self.db.transaction().map_err(e)?;
        for m in &missing {
            index(&tx, m)?;
        }
        tx.commit().map_err(e)
    }

    /// Versions before 0.6.0-beta.7 kept only the first owner's file of an id: the others of the
    /// messages here, once.
    fn claim_missing(&mut self) -> Result<(), String> {
        const CLAIMED: i64 = 1;
        let version = |db: &Connection| db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0)).map_err(e);
        if version(&self.db)? >= CLAIMED {
            return Ok(());
        }
        let with_files: Vec<Message> = {
            let mut st = self.db.prepare("SELECT m.json FROM messages m JOIN search s ON s.id = m.id WHERE s.has & ?1 ORDER BY m.rowid").map_err(e)?;
            let rows = st.query_map([HAS_FILE], |r| r.get::<_, String>(0)).map_err(e)?;
            rows.filter_map(|r| r.ok()).filter_map(parse).collect()
        };
        // (A new store: nothing is written, several rooms may open it at once.)
        if with_files.is_empty() {
            return Ok(());
        }
        // Immediate: it reads first (`cancel`).
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(e)?;
        if version(&tx)? < CLAIMED {
            for m in &with_files {
                claim(&tx, m)?;
            }
            tx.pragma_update(None, "user_version", CLAIMED).map_err(e)?;
        }
        tx.commit().map_err(e)
    }
}

/// What a file is called in the tables `files`, `local_files` and `file_clash`: its id when it
/// came first with that id, as versions before 0.6.0-beta.7 have them all (they open this
/// store too); its whole key when another owner's file has the id.
fn slot(db: &Connection, file: &FileKey) -> Result<String, String> {
    let own = file.to_string();
    let named: bool = db.prepare_cached("SELECT EXISTS (SELECT 1 FROM files WHERE file_id = ?1)").and_then(|mut q| q.query_row([&own], |r| r.get(0))).map_err(e)?;
    if named {
        return Ok(own);
    }
    Ok(match first_owner(db, &file.id)? {
        Some(first) if first.as_deref() != Some(&file.owner) => own,
        _ => file.id.clone(),
    })
}

/// Whose file came first with this id. None: nobody's yet; Some(None): its message is not known.
fn first_owner(db: &Connection, file_id: &str) -> Result<Option<Option<String>>, String> {
    // (A file is its message's author's, `Message::verify`. One of ours not sent yet waits in `cancelled`.)
    let sql = "SELECT json_extract(COALESCE(m.json, c.json), '$.author') FROM files f LEFT JOIN messages m ON m.id = f.msg_id LEFT JOIN cancelled c ON c.id = f.msg_id WHERE f.file_id = ?1";
    db.prepare_cached(sql).and_then(|mut q| q.query_row([file_id], |r| r.get(0)).optional()).map_err(e)
}

fn message_in(db: &Connection, slot: &str) -> Result<Option<Message>, String> {
    let json: Option<String> = db.query_row("SELECT m.json FROM files f JOIN messages m ON m.id = f.msg_id WHERE f.file_id = ?1", [slot], |r| r.get(0)).optional().map_err(e)?;
    Ok(json.and_then(parse))
}

/// Keeps which files message `m` (kept already) has. The first of its author's messages with a
/// file keeps it; a later one with that id for another file marks a clash (`file_clash`).
fn claim(db: &Connection, m: &Message) -> Result<(), String> {
    for f in &m.files {
        let slot = slot(db, &FileKey { id: f.file_id.clone(), owner: m.author.clone() })?;
        if db.execute("INSERT OR IGNORE INTO files (file_id, msg_id) VALUES (?1, ?2)", params![slot, m.id]).map_err(e)? == 1 {
            // A clash of one that had the id before, and is gone, is not this one's.
            db.execute("DELETE FROM file_clash WHERE file_id = ?1", [&slot]).map_err(e)?;
        }
        let first = message_in(db, &slot)?.and_then(|o| o.files.into_iter().find(|x| x.file_id == f.file_id));
        if first.is_some_and(|o| o.sha256 != f.sha256 || o.size != f.size || o.name != f.name || o.mime != f.mime) {
            db.execute("INSERT OR IGNORE INTO file_clash (file_id) VALUES (?1)", [&slot]).map_err(e)?;
        }
    }
    Ok(())
}

fn index(db: &Connection, m: &Message) -> Result<(), String> {
    db.execute("INSERT OR IGNORE INTO search (id, conv, ts, who, body, has) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![m.id, m.conv, m.ts, m.name.to_lowercase(), search_body(m), has_bits(m)]).map_err(e)?;
    Ok(())
}

fn parse(json: String) -> Option<Message> {
    serde_json::from_str(&json).ok()
}

impl SqliteStore {
    fn secrets_from(&self, room: &str, from: Source) -> Result<Vec<String>, String> {
        let mut q = self.db.prepare_cached("SELECT secret FROM room_secrets WHERE room = ?1 AND how >= ?2 ORDER BY how DESC, n").map_err(e)?;
        let rows = q.query_map(params![room, from as i64], |r| r.get(0)).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    fn keep(&mut self, m: &Message, unread: bool, folded: bool) -> Result<bool, String> {
        let json = serde_json::to_string(m).map_err(|x| x.to_string())?;
        // One transaction: readers (their own connections) see the message with its files and
        // search entry or not at all, and it is one write to the disk, not three or more.
        let tx = self.db.transaction().map_err(e)?;
        let n = tx.execute("INSERT OR IGNORE INTO messages (id, conv, ts, day, json) SELECT ?1, ?2, ?3, ?4, ?5 WHERE NOT EXISTS (SELECT 1 FROM cancelled WHERE id = ?1)", params![m.id, m.conv, m.ts, m.day(), json]).map_err(e)?;
        if n == 1 {
            if unread {
                tx.execute("INSERT OR IGNORE INTO seen (id, conv, ts, read) VALUES (?1, ?2, ?3, 0)", params![m.id, m.conv, m.ts]).map_err(e)?;
            }
            if folded {
                tx.execute("INSERT OR IGNORE INTO folded (id, conv, author, ts) VALUES (?1, ?2, ?3, ?4)", params![m.id, m.conv, m.author, m.ts]).map_err(e)?;
            }
            index(&tx, m)?;
            claim(&tx, m)?;
        }
        tx.commit().map_err(e)?;
        Ok(n == 1)
    }
}

impl ChatStore for SqliteStore {
    fn pinned_pq(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        use rusqlite::OptionalExtension;
        self.db.query_row("SELECT pq FROM pq_keys WHERE key = ?1", [key], |r| r.get::<_, Vec<u8>>(0)).optional().map_err(|e| e.to_string())
    }

    fn name_keys(&self, scope: &str, name: &str) -> Result<Vec<String>, String> {
        let mut q = self.db.prepare_cached("SELECT key FROM known_names WHERE scope = ?1 AND name = ?2").map_err(|e| e.to_string())?;
        let rows = q.query_map(rusqlite::params![scope, name], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    fn name_keys_anywhere(&self, name: &str) -> Result<Vec<String>, String> {
        let mut q = self.db.prepare_cached("SELECT DISTINCT key FROM known_names WHERE name = ?1 AND substr(scope, 1, length(?2)) <> ?2").map_err(|e| e.to_string())?;
        let rows = q.query_map(rusqlite::params![name, crate::engine::DIRECT_ROOM], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
    }

    fn add_name_key(&mut self, scope: &str, name: &str, key: &str) -> Result<(), String> {
        self.db.execute("INSERT OR IGNORE INTO known_names (scope, name, key, since) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![scope, name, key, crate::now_ms()]).map(|_| ()).map_err(|e| e.to_string())
    }

    fn knows_key(&self, scope: &str, key: &str) -> Result<bool, String> {
        self.db.query_row("SELECT EXISTS (SELECT 1 FROM known_names WHERE scope = ?1 AND key = ?2)", params![scope, key], |r| r.get(0)).map_err(e)
    }

    fn secrets(&self, room: &str) -> Result<Vec<String>, String> {
        self.secrets_from(room, Source::Heard)
    }

    fn sure_secrets(&self, room: &str) -> Result<Vec<String>, String> {
        self.secrets_from(room, Source::Sure)
    }

    fn forget_heard(&mut self, room: &str) -> Result<(), String> {
        self.db.execute("DELETE FROM room_secrets WHERE room = ?1 AND how = ?2", params![room, Source::Heard as i64]).map(|_| ()).map_err(e)
    }

    fn keep_secrets(&mut self, room: &str, secrets: &[String], how: Source) -> Result<Vec<String>, String> {
        let had = self.secrets(room)?;
        if how == Source::Heard && !had.is_empty() || secrets.is_empty() {
            return Ok(had);
        }
        let tx = self.db.transaction().map_err(e)?;
        for s in &secrets[..if how == Source::Heard { 1 } else { secrets.len() }] {
            let sql = "INSERT OR IGNORE INTO room_secrets (room, secret, how) SELECT ?1, ?2, ?3 WHERE (SELECT count(*) FROM room_secrets WHERE room = ?1 AND how > 0) < ?4 \
                       ON CONFLICT (room, secret) DO UPDATE SET how = max(how, excluded.how)";
            tx.execute(sql, params![room, s, how as i64, crate::secret::MAX_SECRETS as i64]).map_err(e)?;
        }
        tx.commit().map_err(e)?;
        self.secrets(room)
    }

    fn has_own_secret(&self, room: &str) -> Result<bool, String> {
        self.db.query_row("SELECT EXISTS (SELECT 1 FROM room_secrets WHERE room = ?1 AND how = ?2)", params![room, Source::Own as i64], |r| r.get(0)).map_err(e)
    }

    fn knows_anyone(&self, scope: &str) -> Result<bool, String> {
        self.db.query_row("SELECT EXISTS (SELECT 1 FROM known_names WHERE scope = ?1)", [scope], |r| r.get(0)).map_err(e)
    }

    fn verified(&self) -> Result<Vec<String>, String> {
        let mut q = self.db.prepare_cached("SELECT key FROM verified").map_err(e)?;
        let rows = q.query_map([], |r| r.get(0)).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    fn set_verified(&mut self, key: &str, on: bool) -> Result<(), String> {
        let done = if on {
            self.db.execute("INSERT OR IGNORE INTO verified (key, since) VALUES (?1, ?2)", params![key, crate::now_ms()])
        } else {
            self.db.execute("DELETE FROM verified WHERE key = ?1", [key])
        };
        done.map(|_| ()).map_err(e)
    }

    fn pin_pq(&mut self, key: &str, pq: &[u8]) -> Result<(), String> {
        self.db.execute("INSERT OR REPLACE INTO pq_keys (key, pq, since) VALUES (?1, ?2, ?3)", rusqlite::params![key, pq, crate::now_ms()]).map(|_| ()).map_err(|e| e.to_string())
    }

    fn add_new(&mut self, m: &Message, unread: bool) -> Result<bool, String> {
        self.keep(m, unread, false)
    }

    fn list(&self, conv: &str, before: Option<i64>, limit: usize) -> Result<Vec<Message>, String> {
        let mut st = self.db.prepare("SELECT json FROM messages WHERE conv = ?1 AND ts < ?2 AND id NOT IN (SELECT id FROM folded) ORDER BY ts DESC, id DESC LIMIT ?3").map_err(e)?;
        let rows = st.query_map(params![conv, before.unwrap_or(i64::MAX), limit as i64], |r| r.get::<_, String>(0)).map_err(e)?;
        let mut v: Vec<Message> = rows.filter_map(|r| r.ok()).filter_map(parse).collect();
        v.reverse();
        Ok(v)
    }

    fn days(&self, conv: &str, since_day: i64) -> Result<Vec<DaySum>, String> {
        let mut st = self.db.prepare("SELECT day, id FROM messages WHERE conv = ?1 AND day >= ?2 ORDER BY day").map_err(e)?;
        let rows = st.query_map(params![conv, since_day], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).map_err(e)?;
        let mut out: Vec<(i64, Vec<String>)> = vec![];
        for r in rows {
            let (day, id) = r.map_err(e)?;
            match out.last_mut() {
                Some((d, ids)) if *d == day => ids.push(id),
                _ => out.push((day, vec![id])),
            }
        }
        Ok(out.into_iter().map(|(day, ids)| DaySum { day, count: ids.len() as u32, hash: day_hash(&ids) }).collect())
    }

    fn ids_on(&self, conv: &str, day: i64) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare("SELECT id FROM messages WHERE conv = ?1 AND day = ?2").map_err(e)?;
        let rows = st.query_map(params![conv, day], |r| r.get::<_, String>(0)).map_err(e)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    fn get(&self, ids: &[String]) -> Result<Vec<Message>, String> {
        let mut st = self.db.prepare("SELECT json FROM messages WHERE id = ?1").map_err(e)?;
        let mut v = vec![];
        for id in ids {
            if let Some(j) = st.query_row(params![id], |r| r.get::<_, String>(0)).optional().map_err(e)? {
                v.extend(parse(j));
            }
        }
        Ok(v)
    }

    fn prune(&mut self, before_ts: i64) -> Result<usize, String> {
        let tx = self.db.transaction().map_err(e)?;
        for table in ["acks", "quiet"] {
            tx.execute(&format!("DELETE FROM {table} WHERE id IN (SELECT id FROM messages WHERE ts < ?1)"), params![before_ts]).map_err(e)?;
        }
        tx.execute("DELETE FROM local_files WHERE file_id IN (SELECT file_id FROM files WHERE msg_id IN (SELECT id FROM messages WHERE ts < ?1))", params![before_ts]).map_err(e)?;
        tx.execute("DELETE FROM files WHERE msg_id IN (SELECT id FROM messages WHERE ts < ?1)", params![before_ts]).map_err(e)?;
        tx.execute("DELETE FROM local_files WHERE file_id IN (SELECT file_id FROM files WHERE msg_id IN (SELECT id FROM cancelled WHERE ts < ?1))", params![before_ts]).map_err(e)?;
        tx.execute("DELETE FROM files WHERE msg_id IN (SELECT id FROM cancelled WHERE ts < ?1)", params![before_ts]).map_err(e)?;
        for table in ["search", "seen", "cancelled", "told", "folded"] {
            tx.execute(&format!("DELETE FROM {table} WHERE ts < ?1"), params![before_ts]).map_err(e)?;
        }
        let n = tx.execute("DELETE FROM messages WHERE ts < ?1", params![before_ts]).map_err(e)?;
        tx.commit().map_err(e)?;
        Ok(n)
    }

    fn ack(&mut self, id: &str, by: &str) -> Result<(), String> {
        self.db.execute("INSERT OR IGNORE INTO acks (id, by_key) VALUES (?1, ?2)", params![id, by]).map_err(e)?;
        Ok(())
    }

    fn acks(&self, id: &str) -> Result<usize, String> {
        self.db.query_row("SELECT COUNT(*) FROM acks WHERE id = ?1", params![id], |r| r.get::<_, i64>(0)).map(|n| n as usize).map_err(e)
    }

    fn ack_day(&mut self, conv: &str, day: i64, author: &str, by: &str) -> Result<Option<String>, String> {
        let mut st = self.db.prepare_cached("INSERT OR IGNORE INTO acks (id, by_key) SELECT id, ?4 FROM messages WHERE conv = ?1 AND day = ?2 AND json_extract(json, '$.author') = ?3 ORDER BY ts RETURNING id").map_err(e)?;
        let rows = st.query_map(params![conv, day, author, by], |r| r.get(0)).map_err(e)?;
        Ok(rows.collect::<Result<Vec<String>, _>>().map_err(e)?.pop())
    }

    fn quiet(&mut self, id: &str, by: &str) -> Result<(), String> {
        self.db.execute("INSERT OR IGNORE INTO quiet (id, by_key) SELECT ?1, ?2 WHERE NOT EXISTS (SELECT 1 FROM acks WHERE id = ?1 AND by_key = ?2)", params![id, by]).map(|_| ()).map_err(e)
    }

    fn quiet_day(&mut self, conv: &str, day: i64, author: &str, by: &str) -> Result<(), String> {
        let sql = "INSERT OR IGNORE INTO quiet (id, by_key) SELECT id, ?4 FROM messages m WHERE conv = ?1 AND day = ?2 AND json_extract(json, '$.author') = ?3 AND NOT EXISTS (SELECT 1 FROM acks a WHERE a.id = m.id AND a.by_key = ?4)";
        self.db.execute(sql, params![conv, day, author, by]).map(|_| ()).map_err(e)
    }

    fn quiet_acks(&self, id: &str, me: &str) -> Result<usize, String> {
        self.db.query_row("SELECT COUNT(*) FROM quiet JOIN acks USING (id, by_key) WHERE id = ?1 AND by_key <> ?2", params![id, me], |r| r.get::<_, i64>(0)).map(|n| n as usize).map_err(e)
    }

    fn quiet_keys(&self) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare_cached("SELECT DISTINCT by_key FROM quiet").map_err(e)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    fn unquiet(&mut self, by: &str, convs: &[String]) -> Result<Vec<String>, String> {
        let mut out = vec![];
        for conv in convs {
            let mut st = self.db.prepare_cached("DELETE FROM quiet WHERE by_key = ?1 AND id IN (SELECT id FROM messages WHERE conv = ?2) RETURNING id").map_err(e)?;
            let rows = st.query_map(params![by, conv], |r| r.get(0)).map_err(e)?;
            out.extend(rows.collect::<Result<Vec<String>, _>>().map_err(e)?);
        }
        Ok(out)
    }

    fn authors(&self) -> Result<Vec<(String, String)>, String> {
        let mut st = self.db.prepare("SELECT json_extract(json, '$.author') AS author, json_extract(json, '$.name'), MAX(ts) FROM messages GROUP BY author").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    fn push_addresses(&self, room: &str, key: Option<&str>) -> Result<Vec<Kept>, String> {
        let mut st = self.db.prepare_cached("SELECT key, device, address FROM push WHERE room = ?1 AND (?2 IS NULL OR key = ?2) AND since > ?3").map_err(e)?;
        let rows = st.query_map(params![room, key, crate::now_ms() - crate::KEEP_DAYS * crate::DAY_MS], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?))).map_err(e)?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(|(key, device, json)| Some(Kept { key, device, to: serde_json::from_str(&json).ok()? })).collect())
    }

    fn keep_push(&mut self, room: &str, k: &Kept) -> Result<(), String> {
        let json = serde_json::to_string(&k.to).map_err(|x| x.to_string())?;
        let tx = self.db.transaction().map_err(e)?;
        tx.execute("INSERT OR REPLACE INTO push (room, key, device, address, since) VALUES (?1, ?2, ?3, ?4, ?5)", params![room, k.key, k.device, json, crate::now_ms()]).map_err(e)?;
        tx.execute("DELETE FROM push WHERE room = ?1 AND key = ?2 AND device NOT IN (SELECT device FROM push WHERE room = ?1 AND key = ?2 ORDER BY since DESC, rowid DESC LIMIT ?3)", params![room, k.key, MAX_DEVICES as i64]).map_err(e)?;
        tx.commit().map_err(e)
    }

    fn drop_push(&mut self, room: &str, key: &str, device: &str) -> Result<(), String> {
        self.db.execute("DELETE FROM push WHERE key = ?1 AND device = ?2 AND room = ?3", params![key, device, room]).map(|_| ()).map_err(e)
    }

    fn drop_endpoint(&mut self, key: &str, endpoint: &str) -> Result<(), String> {
        self.db.execute("DELETE FROM push WHERE key = ?1 AND json_extract(address, '$.endpoint') = ?2", params![key, endpoint]).map(|_| ()).map_err(e)
    }

    fn unread(&self) -> Result<Vec<(String, u32)>, String> {
        let mut st = self.db.prepare_cached("SELECT conv, COUNT(*) FROM seen WHERE read = 0 GROUP BY conv").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    fn unread_ids(&self, conv: Option<&str>) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare_cached("SELECT id FROM seen WHERE read = 0 AND (?1 IS NULL OR conv = ?1)").map_err(e)?;
        let rows = st.query_map(params![conv], |r| r.get(0)).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    fn read(&mut self, ids: &[String]) -> Result<bool, String> {
        let tx = self.db.transaction().map_err(e)?;
        let mut news = false;
        for id in ids {
            let here = tx.prepare_cached("UPDATE seen SET read = 1 WHERE id = ?1 AND read = 0").and_then(|mut st| st.execute(params![id])).map_err(e)?;
            news |= here > 0;
            // One not here yet comes as read.
            tx.prepare_cached("INSERT OR IGNORE INTO seen (id, conv, ts, read) VALUES (?1, '', ?2, 1)").and_then(|mut st| st.execute(params![id, crate::now_ms()])).map_err(e)?;
        }
        tx.commit().map_err(e)?;
        Ok(news)
    }

    fn read_of(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare_cached("SELECT COALESCE((SELECT read FROM seen WHERE id = ?1), EXISTS (SELECT 1 FROM messages WHERE id = ?1) AND NOT EXISTS (SELECT 1 FROM folded WHERE id = ?1))").map_err(e)?;
        let mut out = vec![];
        for id in ids {
            if st.query_row(params![id], |r| r.get(0)).map_err(e)? {
                out.push(id.clone());
            }
        }
        Ok(out)
    }

    fn unread_last(&mut self, conv: &str, me: &str, n: usize) -> Result<(), String> {
        self.db.execute("INSERT OR IGNORE INTO seen (id, conv, ts, read) SELECT id, conv, ts, 0 FROM messages WHERE conv = ?1 AND json_extract(json, '$.author') <> ?2 AND id NOT IN (SELECT id FROM folded) ORDER BY ts DESC, id DESC LIMIT ?3", params![conv, me, n as i64]).map(|_| ()).map_err(e)
    }

    fn cancel(&mut self, id: &str, me: &str) -> Result<Cancel, String> {
        // Immediate, as it reads first: while another room's engine writes, one that only turns
        // into a writer fails at once, without the wait of `busy_timeout`.
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(e)?;
        let json: Option<String> = tx.query_row("SELECT json FROM messages WHERE id = ?1", params![id], |r| r.get(0)).optional().map_err(e)?;
        let Some(m) = json.clone().and_then(parse) else {
            tx.execute("INSERT OR IGNORE INTO cancelled (id, ts) VALUES (?1, ?2)", params![id, crate::now_ms()]).map_err(e)?;
            tx.commit().map_err(e)?;
            return Ok(Cancel::Marked);
        };
        if m.author != me {
            return Ok(Cancel::NotOurs);
        }
        let reached: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM acks WHERE id = ?1 AND by_key <> ?2) OR EXISTS (SELECT 1 FROM told WHERE id = ?1)", params![id, me], |r| r.get(0)).map_err(e)?;
        if reached {
            return Ok(Cancel::Reached);
        }
        // (Its files' rows wait with it: without the message nobody is given them.)
        tx.execute("INSERT OR REPLACE INTO cancelled (id, ts, json) VALUES (?1, ?2, ?3)", params![id, m.ts, json]).map_err(e)?;
        for sql in ["DELETE FROM messages WHERE id = ?1", "DELETE FROM search WHERE id = ?1", "DELETE FROM acks WHERE id = ?1"] {
            tx.execute(sql, params![id]).map_err(e)?;
        }
        tx.commit().map_err(e)?;
        Ok(Cancel::Done)
    }

    fn cancelled(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare_cached("SELECT EXISTS (SELECT 1 FROM cancelled WHERE id = ?1)").map_err(e)?;
        let mut out = vec![];
        for id in ids {
            if st.query_row(params![id], |r| r.get(0)).map_err(e)? {
                out.push(id.clone());
            }
        }
        Ok(out)
    }

    fn all_cancelled(&self) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare_cached("SELECT id FROM cancelled").map_err(e)?;
        let rows = st.query_map([], |r| r.get(0)).map_err(e)?;
        rows.collect::<Result<_, _>>().map_err(e)
    }

    fn cancelled_message(&self, id: &str) -> Result<Option<Message>, String> {
        let json = self.db.query_row("SELECT json FROM cancelled WHERE id = ?1", params![id], |r| r.get::<_, Option<String>>(0)).optional().map_err(e)?;
        Ok(json.flatten().and_then(parse))
    }

    fn restore(&mut self, id: &str) -> Result<Option<Message>, String> {
        let m = self.cancelled_message(id)?;
        self.db.execute("DELETE FROM cancelled WHERE id = ?1", params![id]).map_err(e)?;
        if let Some(m) = &m {
            self.add(m)?;
        }
        Ok(m)
    }

    fn told(&mut self, id: &str) -> Result<(), String> {
        self.db.execute("INSERT OR IGNORE INTO told (id, ts) VALUES (?1, ?2)", params![id, crate::now_ms()]).map(|_| ()).map_err(e)
    }

    fn reached(&self, id: &str, me: &str) -> Result<(Vec<String>, bool), String> {
        let mut st = self.db.prepare_cached("SELECT by_key FROM acks WHERE id = ?1 AND by_key <> ?2").map_err(e)?;
        let by = st.query_map(params![id, me], |r| r.get(0)).map_err(e)?.collect::<Result<_, _>>().map_err(e)?;
        Ok((by, self.db.query_row("SELECT EXISTS (SELECT 1 FROM told WHERE id = ?1)", params![id], |r| r.get(0)).map_err(e)?))
    }

    fn add_folded(&mut self, m: &Message) -> Result<bool, String> {
        self.keep(m, false, true)
    }

    fn folded(&self, ids: &[String]) -> Result<Vec<String>, String> {
        let mut st = self.db.prepare_cached("SELECT EXISTS (SELECT 1 FROM folded WHERE id = ?1)").map_err(e)?;
        let mut out = vec![];
        for id in ids {
            if st.query_row(params![id], |r| r.get(0)).map_err(e)? {
                out.push(id.clone());
            }
        }
        Ok(out)
    }

    fn unfold(&mut self, conv: &str, key: &str) -> Result<Vec<Message>, String> {
        // Looked at first without a write: this is asked each time anyone comes.
        let any: bool = self.db.query_row("SELECT EXISTS (SELECT 1 FROM folded WHERE conv = ?1 AND author = ?2)", params![conv, key], |r| r.get(0)).map_err(e)?;
        if !any {
            return Ok(vec![]);
        }
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(e)?;
        let out: Vec<Message> = {
            let mut st = tx.prepare("SELECT m.json FROM folded f JOIN messages m ON m.id = f.id WHERE f.conv = ?1 AND f.author = ?2 ORDER BY m.ts, m.id").map_err(e)?;
            let rows = st.query_map(params![conv, key], |r| r.get::<_, String>(0)).map_err(e)?;
            rows.filter_map(|r| r.ok()).filter_map(parse).collect()
        };
        tx.execute("INSERT OR IGNORE INTO seen (id, conv, ts, read) SELECT id, conv, ts, 0 FROM folded WHERE conv = ?1 AND author = ?2", params![conv, key]).map_err(e)?;
        tx.execute("DELETE FROM folded WHERE conv = ?1 AND author = ?2", params![conv, key]).map_err(e)?;
        tx.commit().map_err(e)?;
        Ok(out)
    }

    fn list_all(&self, conv: &str, before: Option<i64>, limit: usize) -> Result<Vec<(Message, bool)>, String> {
        let mut st = self.db.prepare("SELECT json, EXISTS (SELECT 1 FROM folded f WHERE f.id = messages.id) FROM messages WHERE conv = ?1 AND ts < ?2 ORDER BY ts DESC, id DESC LIMIT ?3").map_err(e)?;
        let rows = st.query_map(params![conv, before.unwrap_or(i64::MAX), limit as i64], |r| Ok((r.get::<_, String>(0)?, r.get(1)?))).map_err(e)?;
        let mut v: Vec<(Message, bool)> = rows.filter_map(|r| r.ok()).filter_map(|(json, folded)| Some((parse(json)?, folded))).collect();
        v.reverse();
        Ok(v)
    }

    fn first_met(&self, scope: &str) -> Result<Option<i64>, String> {
        self.db.query_row("SELECT MIN(since) FROM known_names WHERE scope = ?1", [scope], |r| r.get(0)).map_err(e)
    }

    fn acked_by(&self, id: &str, key: &str) -> Result<bool, String> {
        Ok(self.db.query_row("SELECT 1 FROM acks WHERE id = ?1 AND by_key = ?2", params![id, key], |_| Ok(())).optional().map_err(e)?.is_some())
    }

    fn file_message(&self, file: &FileKey) -> Result<Option<Message>, String> {
        message_in(&self.db, &slot(&self.db, file)?)
    }

    fn first_owner(&self, file_id: &str) -> Result<Option<String>, String> {
        Ok(first_owner(&self.db, file_id)?.flatten())
    }

    fn set_local(&mut self, f: &LocalFile) -> Result<(), String> {
        let slot = slot(&self.db, &f.file)?;
        self.db.execute("INSERT OR REPLACE INTO local_files (file_id, path, conv, size, mine) VALUES (?1, ?2, ?3, ?4, ?5)", params![slot, f.path.to_string_lossy(), f.conv, f.size as i64, f.mine]).map_err(e)?;
        Ok(())
    }

    #[cfg(test)]
    fn locals(&self) -> Result<usize, String> {
        self.db.query_row("SELECT COUNT(*) FROM local_files", [], |r| r.get::<_, i64>(0)).map(|n| n as usize).map_err(e)
    }

    fn drop_local(&mut self, file: &FileKey) -> Result<(), String> {
        self.db.execute("DELETE FROM local_files WHERE file_id = ?1", [slot(&self.db, file)?]).map_err(e)?;
        Ok(())
    }

    fn file_clash(&self, file: &FileKey) -> Result<bool, String> {
        self.db.query_row("SELECT EXISTS (SELECT 1 FROM file_clash WHERE file_id = ?1)", [slot(&self.db, file)?], |r| r.get(0)).map_err(e)
    }

    fn local(&self, file: &FileKey) -> Result<Option<LocalFile>, String> {
        self.db
            .query_row("SELECT path, conv, size, mine FROM local_files WHERE file_id = ?1", [slot(&self.db, file)?], |r| Ok(LocalFile { file: file.clone(), path: r.get::<_, String>(0)?.into(), conv: r.get(1)?, size: r.get::<_, i64>(2)? as u64, mine: r.get(3)? }))
            .optional()
            .map_err(e)
    }

    fn search(&self, q: &Search, limit: usize) -> Result<Vec<Message>, String> {
        let mut sql = String::from("SELECT m.json FROM search s JOIN messages m ON m.id = s.id WHERE s.id NOT IN (SELECT id FROM folded)");
        let mut args: Vec<rusqlite::types::Value> = vec![];
        for w in q.text.to_lowercase().split_whitespace() {
            sql.push_str(" AND s.body LIKE ? ESCAPE '\\'");
            args.push(like(w).into());
        }
        if !q.convs.is_empty() {
            sql.push_str(&format!(" AND s.conv IN ({})", vec!["?"; q.convs.len()].join(",")));
            args.extend(q.convs.iter().map(|c| c.clone().into()));
        }
        if let Some(f) = q.from.as_deref().filter(|f| !f.is_empty()) {
            sql.push_str(" AND s.who LIKE ? ESCAPE '\\'");
            let mut p = like(&f.to_lowercase());
            p.remove(0);
            args.push(p.into());
        }
        if q.has != 0 {
            sql.push_str(" AND (s.has & ?) = ?");
            args.push((q.has as i64).into());
            args.push((q.has as i64).into());
        }
        if let Some(a) = q.after {
            sql.push_str(" AND s.ts >= ?");
            args.push(a.into());
        }
        if let Some(b) = q.before {
            sql.push_str(" AND s.ts < ?");
            args.push(b.into());
        }
        sql.push_str(" ORDER BY s.ts DESC, s.id DESC LIMIT ?");
        args.push((limit as i64).into());
        let mut st = self.db.prepare(&sql).map_err(e)?;
        let rows = st.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0)).map_err(e)?;
        Ok(rows.filter_map(|r| r.ok()).filter_map(parse).collect())
    }

    fn reader(&self) -> Option<Reader> {
        let path = self.path.clone()?;
        Some(std::sync::Arc::new(move || Self::open_reader(&path).map(|s| Box::new(s) as Box<dyn ChatStore>)))
    }

    fn convs(&self) -> Result<Vec<(String, i64)>, String> {
        let mut st = self.db.prepare("SELECT conv, MAX(ts) AS last FROM messages GROUP BY conv ORDER BY last DESC").map_err(e)?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(e)?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Identity;
    use crate::DAY_MS;

    #[test]
    fn a_room_keeps_no_more_than_so_many_secrets() {
        let mut s = SqliteStore::memory().unwrap();
        let many: Vec<String> = (0..crate::secret::MAX_SECRETS * 3).map(|_| crate::secret::new_secret()).collect();
        // Only heard of: one, the first.
        assert_eq!(s.keep_secrets("room:r", &many[..3], Source::Heard).unwrap(), many[..1]);
        assert_eq!(s.keep_secrets("room:r", &many[1..3], Source::Heard).unwrap(), many[..1]);
        assert!(s.sure_secrets("room:r").unwrap().is_empty());
        assert_eq!(s.keep_secrets("room:r", &many[1..2], Source::Sure).unwrap(), [many[1].clone(), many[0].clone()]);
        assert_eq!(s.keep_secrets("room:q", &many[..1], Source::Heard).unwrap(), many[..1]);
        assert_eq!(s.keep_secrets("room:q", &many[..1], Source::Sure).unwrap(), s.sure_secrets("room:q").unwrap(), "the same one, sure now");
        s.forget_heard("room:r").unwrap();
        s.forget_heard("room:q").unwrap();
        assert_eq!(s.secrets("room:r").unwrap(), many[1..2]);
        assert!(!s.has_own_secret("room:r").unwrap());
        s.keep_secrets("room:r", &many[2..3], Source::Own).unwrap();
        assert!(s.has_own_secret("room:r").unwrap());
        // Our own goes into invites; the ones there stay, whatever comes.
        let kept = s.keep_secrets("room:r", &many[3..], Source::Sure).unwrap();
        assert_eq!(kept, s.sure_secrets("room:r").unwrap());
        assert_eq!(kept, [&many[2..3], &many[1..2], &many[3..crate::secret::MAX_SECRETS + 1]].concat());
        s.keep_secrets("room:q", &many[..1], Source::Own).unwrap();
        assert_eq!(s.db.query_row("SELECT count(*) FROM room_secrets", [], |r| r.get::<_, i64>(0)).unwrap(), crate::secret::MAX_SECRETS as i64 + 1);
    }

    #[test]
    fn add_list_days_prune() {
        let mut s = SqliteStore::memory().unwrap();
        let a = Identity::generate();
        let day0 = 20_000 * DAY_MS;
        let m1 = a.write("room:x", "A", day0 + 10, "one", None, vec![]);
        let m2 = a.write("room:x", "A", day0 + 20, "two", None, vec![]);
        let m3 = a.write("room:x", "A", day0 + DAY_MS + 5, "three", None, vec![]);
        let other = a.write("room:y", "A", day0 + 30, "elsewhere", None, vec![]);
        for m in [&m1, &m2, &m3, &other] {
            assert!(s.add(m).unwrap());
        }
        assert!(!s.add(&m1).unwrap(), "twice is once");
        let l = s.list("room:x", None, 10).unwrap();
        assert_eq!(l.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), ["one", "two", "three"]);
        assert_eq!(s.list("room:x", None, 2).unwrap()[0].text, "two", "the last two, oldest first");
        let d = s.days("room:x", 0).unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!((d[0].count, d[1].count), (2, 1));
        assert_eq!(d[0].hash, day_hash(&[m2.id.clone(), m1.id.clone()]), "order does not matter");
        assert_eq!(s.ids_on("room:x", 20_000).unwrap().len(), 2);
        assert_eq!(s.get(&[m3.id.clone(), "nope".into()]).unwrap(), vec![m3.clone()]);
        s.ack(&m1.id, "k1").unwrap();
        s.ack(&m1.id, "k1").unwrap();
        s.ack(&m1.id, "k2").unwrap();
        assert_eq!(s.acks(&m1.id).unwrap(), 2);
        assert_eq!(s.prune(day0 + DAY_MS).unwrap(), 3);
        assert_eq!(s.list("room:x", None, 10).unwrap(), vec![m3]);
        assert_eq!(s.acks(&m1.id).unwrap(), 0);
    }

    /// The ML-DSA key kept for a member: the last one given (a new one replaces it).
    #[test]
    fn what_is_taken_back_does_not_come_again_until_given_back() {
        let me = crate::Identity::generate();
        let mut s = SqliteStore::memory().unwrap();
        let m = |t: &str| me.write("room:r", "Ann", 5, t, None, vec![]);
        let (here, never) = (m("here"), m("never here"));
        assert!(s.add(&here).unwrap());
        assert_eq!(s.cancel(&here.id, &me.public()).unwrap(), Cancel::Done);
        // Its word came before the message itself.
        assert_eq!(s.cancel(&never.id, &me.public()).unwrap(), Cancel::Marked);
        assert!(!s.add(&here).unwrap() && !s.add(&never).unwrap());
        assert_eq!(s.restore(&here.id).unwrap().map(|m| m.id), Some(here.id.clone()));
        assert!(s.restore(&never.id).unwrap().is_none() && s.add(&never).unwrap());
        assert!(!s.add(&here).unwrap(), "here already");
        s.prune(6).unwrap();
        assert!(s.all_cancelled().unwrap().is_empty());
    }

    #[test]
    fn pq_key_pinned_latest() {
        let dir = crate::test_folder::Folder::new("store");
        let p = dir.join("chat.db");
        let mut s = SqliteStore::open(&p).unwrap();
        assert_eq!(s.pinned_pq("k1").unwrap(), None);
        s.pin_pq("k1", b"first").unwrap();
        s.pin_pq("k1", b"second").unwrap();
        drop(s);
        assert_eq!(SqliteStore::open(&p).unwrap().pinned_pq("k1").unwrap().as_deref(), Some(&b"second"[..]));
    }

    #[test]
    fn kept_across_reopen() {
        let dir = crate::test_folder::Folder::new("store");
        let p = dir.join("chat.db");
        let a = Identity::generate();
        let m = a.write("room:x", "A", 5, "kept", None, vec![]);
        SqliteStore::open(&p).unwrap().add(&m).unwrap();
        assert_eq!(SqliteStore::open(&p).unwrap().get(&[m.id.clone()]).unwrap(), vec![m]);
    }

    #[test]
    fn a_cancel_waits_for_another_rooms_write() {
        let dir = crate::test_folder::Folder::new("cancel");
        let p = dir.join("chat.db");
        let me = Identity::generate();
        let m = me.write("r", "A", 1, "late", None, vec![]);
        let mut st = SqliteStore::open(&p).unwrap();
        st.add(&m).unwrap();
        let other = SqliteStore::open(&p).unwrap();
        other.db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            other.db.execute_batch("COMMIT").unwrap();
        });
        assert!(matches!(st.cancel(&m.id, &m.author), Ok(Cancel::Done)));
        t.join().unwrap();
    }

    fn file(name: &str, mime: &str) -> crate::FileRef {
        crate::FileRef { file_id: crate::model::random_hex(16), sha256: "0".repeat(64), name: name.into(), size: 10, mime: mime.into(), owner: String::new(), thumb: None }
    }

    fn texts(v: Vec<Message>) -> Vec<String> {
        v.into_iter().map(|m| m.text).collect()
    }

    #[test]
    fn search_text_files_filters() {
        let mut s = SqliteStore::memory().unwrap();
        let (a, b) = (Identity::generate(), Identity::generate());
        let m = [
            a.write("room:x", "Олена", 10, "Привіт, ГРА о дев'ятій", None, vec![]),
            b.write("room:x", "Taras", 20, "see https://example.org", None, vec![]),
            b.write("room:x", "Taras", 30, "run `cargo build` 100% done", None, vec![]),
            a.write_files(a.write("room:y", "Олена", 40, "", None, vec![]), vec![file("Save_Game.zip", "application/zip"), file("shot.png", "image/png")]),
            a.write("dm:1:2", "Олена", 50, "гра завтра", None, vec![]),
        ];
        for x in &m {
            s.add(x).unwrap();
        }
        let q = |q: Search| texts(s.search(&q, 10).unwrap());
        // Any case, Cyrillic too, every word anywhere; newest first.
        assert_eq!(q(Search { text: "гра".into(), ..Default::default() }), vec!["гра завтра", "Привіт, ГРА о дев'ятій"]);
        assert_eq!(q(Search { text: "дев'ятій привіт".into(), ..Default::default() }), vec!["Привіт, ГРА о дев'ятій"]);
        // A file's name; % and _ are themselves, not patterns.
        assert_eq!(s.search(&Search { text: "save_game".into(), ..Default::default() }, 10).unwrap().len(), 1);
        assert_eq!(s.search(&Search { text: "save%".into(), ..Default::default() }, 10).unwrap().len(), 0);
        assert_eq!(q(Search { text: "100%".into(), ..Default::default() }), vec!["run `cargo build` 100% done"]);
        // Chats, author, kinds, time.
        assert_eq!(q(Search { text: "гра".into(), convs: vec!["room:x".into()], ..Default::default() }), vec!["Привіт, ГРА о дев'ятій"]);
        assert_eq!(s.search(&Search { from: Some("ole".into()), ..Default::default() }, 10).unwrap().len(), 0);
        assert_eq!(s.search(&Search { from: Some("ОЛ".into()), ..Default::default() }, 10).unwrap().len(), 3);
        assert_eq!(q(Search { has: HAS_LINK, ..Default::default() }), vec!["see https://example.org"]);
        assert_eq!(q(Search { has: HAS_CODE, ..Default::default() }), vec!["run `cargo build` 100% done"]);
        assert_eq!(s.search(&Search { has: HAS_FILE | HAS_IMAGE, ..Default::default() }, 10).unwrap().len(), 1);
        assert_eq!(q(Search { after: Some(20), before: Some(40), ..Default::default() }), vec!["run `cargo build` 100% done", "see https://example.org"]);
        assert_eq!(s.search(&Search::default(), 2).unwrap().len(), 2);
        // Pruned messages are not found.
        s.prune(35).unwrap();
        assert_eq!(texts(s.search(&Search { text: "гра".into(), ..Default::default() }, 10).unwrap()), vec!["гра завтра"]);
    }

    #[test]
    fn search_finds_messages_kept_before_it() {
        let dir = crate::test_folder::Folder::new("store");
        let p = dir.join("chat.db");
        let a = Identity::generate();
        let m = a.write("room:x", "A", 5, "old words", None, vec![]);
        {
            let mut st = SqliteStore::open(&p).unwrap();
            st.add(&m).unwrap();
            // As a store from before search: the message without its search row.
            st.db.execute("DELETE FROM search", []).unwrap();
            assert_eq!(st.search(&Search { text: "old".into(), ..Default::default() }, 10).unwrap().len(), 0);
        }
        assert_eq!(SqliteStore::open(&p).unwrap().search(&Search { text: "old".into(), ..Default::default() }, 10).unwrap(), vec![m]);
    }

    fn shared(who: &Identity, ts: i64, id: &str, name: &str) -> Message {
        let f = crate::FileRef { file_id: id.into(), owner: who.public(), ..file(name, "") };
        who.write("room:x", "x", ts, "", None, vec![f])
    }

    fn of(who: &Identity, id: &str) -> FileKey {
        FileKey { id: id.into(), owner: who.public() }
    }

    /// The first file with an id goes, and a clash of it with it: that says nothing of a file of
    /// another owner's, there meanwhile or come later.
    #[test]
    fn a_clash_goes_with_its_file() {
        let mut s = SqliteStore::memory().unwrap();
        let (a, b, c) = (Identity::generate(), Identity::generate(), Identity::generate());
        let place = |who: &Identity| LocalFile { file: of(who, "f"), path: who.public().into(), conv: "room:x".into(), size: 10, mine: false };
        for m in [shared(&a, 1, "f", "1"), shared(&a, 2, "f", "2"), shared(&b, 50, "f", "3")] {
            s.add(&m).unwrap();
        }
        s.set_local(&place(&a)).unwrap();
        s.set_local(&place(&b)).unwrap();
        assert!(s.file_clash(&of(&a, "f")).unwrap() && !s.file_clash(&of(&b, "f")).unwrap());
        s.prune(10).unwrap();
        s.add(&shared(&c, 60, "f", "4")).unwrap();
        assert!(!s.file_clash(&of(&c, "f")).unwrap());
        assert_eq!(s.local(&of(&c, "f")).unwrap(), None);
        assert_eq!(s.local(&of(&a, "f")).unwrap(), None);
        assert_eq!(s.local(&of(&b, "f")).unwrap(), Some(place(&b)));
        assert_eq!(s.file_message(&of(&b, "f")).unwrap().unwrap().author, b.public());
        // Its last message gone, nothing is left of a file here.
        s.prune(55).unwrap();
        assert_eq!((s.local(&of(&b, "f")).unwrap(), s.locals().unwrap()), (None, 0));
    }

    /// A store of a version before 0.6.0-beta.7: what it knew of the files stands, and the ones it
    /// left out for another owner's with that id are found.
    #[test]
    fn files_left_out_before_are_found() {
        let dir = crate::test_folder::Folder::new("store");
        let p = dir.join("chat.db");
        let (a, b) = (Identity::generate(), Identity::generate());
        let place = LocalFile { file: of(&a, "f"), path: "f.bin".into(), conv: "room:x".into(), size: 10, mine: false };
        {
            let mut st = SqliteStore::open(&p).unwrap();
            st.add(&shared(&a, 1, "f", "1")).unwrap();
            st.add(&shared(&b, 2, "f", "2")).unwrap();
            st.db.execute("DELETE FROM files WHERE file_id <> 'f'", []).unwrap();
            st.db.execute("INSERT INTO local_files (file_id, path, conv, size, mine) VALUES ('f', 'f.bin', 'room:x', 10, 0)", []).unwrap();
            assert_eq!(st.file_message(&of(&b, "f")).unwrap(), None);
        }
        for _ in 0..2 {
            let st = SqliteStore::open(&p).unwrap();
            assert_eq!(st.file_message(&of(&b, "f")).unwrap().unwrap().author, b.public());
            assert_eq!(st.file_message(&of(&a, "f")).unwrap().unwrap().author, a.public());
            assert_eq!(st.local(&of(&a, "f")).unwrap(), Some(place.clone()));
            assert_eq!(st.local(&of(&b, "f")).unwrap(), None);
            assert!(!st.file_clash(&of(&a, "f")).unwrap() && !st.file_clash(&of(&b, "f")).unwrap());
        }
    }

    /// Several rooms open the store of a new profile at once: all get it (one was refused as
    /// "database is locked" and had no chat until the next start).
    #[test]
    fn a_new_store_opens_for_all_at_once() {
        for _ in 0..20 {
            let dir = crate::test_folder::Folder::new("store");
            let p = dir.join("chat.db");
            let start = std::sync::Barrier::new(3);
            let failed: Vec<String> = std::thread::scope(|s| {
                let all: Vec<_> = (0..3).map(|_| s.spawn(|| { start.wait(); SqliteStore::open(&p).err() })).collect();
                all.into_iter().filter_map(|t| t.join().unwrap()).collect()
            });
            assert!(failed.is_empty(), "{failed:?}");
        }
    }

    /// cargo test -p chat --release -- --ignored --nocapture search_speed
    #[test]
    #[ignore]
    fn search_speed() {
        let mut s = SqliteStore::memory().unwrap();
        let a = Identity::generate();
        let words = ["гра", "стрім", "build", "привіт", "завтра", "save", "code", "match"];
        s.db.execute_batch("BEGIN").unwrap();
        for i in 0..50_000i64 {
            let t = format!("{} {} message number {i} with some more text to look through", words[(i % 8) as usize], words[((i / 8) % 8) as usize]);
            s.add(&a.write(if i % 3 == 0 { "room:x" } else { "room:y" }, "A", i, &t, None, vec![])).unwrap();
        }
        s.db.execute_batch("COMMIT").unwrap();
        let mut ms = vec![];
        for q in ["гра стрім", "number 4999", "nothing like this", "привіт"] {
            let t = std::time::Instant::now();
            let n = s.search(&Search { text: q.into(), ..Default::default() }, 50).unwrap().len();
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            println!("{q:20} {n:3} found  {:.1} ms", ms.last().unwrap());
        }
    }
}
