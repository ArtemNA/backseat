//! Moving the chat profile to another PC: this install's chat key (who its user is to the
//! others: private chats, the pair of a direct connection, permissions given to them) and, if
//! wanted, its chat history, in one file.
//!
//! Export writes the file while the app runs. Import cannot swap the key of a running app (it
//! is read once, and the store is open): it puts the new files next to the old ones
//! ("*.import") and the app starts again; `apply_staged`, first thing at the next start, puts
//! them in place and keeps the old ones ("*.before-import").
//!
//! The file holds the secret key in the clear: whoever has it can write as this person. The
//! UI says so; nothing here ever logs it.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const FORMAT: &str = "backseat-profile";
/// Biggest profile file read (a chat store can grow; this is far past any real one).
const MAX_FILE: u64 = 2 << 30;

// What the UI says in the person's language.
pub const NOT_A_PROFILE: &str = "not a profile";
pub const NEWER: &str = "a profile from a newer Backseat: update it first";
pub const DAMAGED: &str = "the profile is damaged";
pub const TOO_BIG: &str = "the chat history is too big for a profile";

/// What every version of the file has, whatever else it holds.
#[derive(Deserialize)]
struct Head {
    format: String,
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct File {
    format: String,
    version: u32,
    /// The secret key, 64 hex digits (as chat.key holds it).
    key: String,
    /// The public key (hex), to show whose profile it is before taking it.
    public: String,
    /// The chat store (chat.db), base64; None: the key alone.
    #[serde(default)]
    db: Option<String>,
    /// The post-quantum key (chat.key.pq, hex; 0.5). None: a profile from before 0.5 (a new
    /// one is made after the import; members who saw the old one then link without the layer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pq: Option<String>,
    /// The saved rooms, as the state file has them: for a phone (`add_phone`) only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rooms: Option<serde_json::Value>,
}

/// What an export or a check of a file found.
#[derive(Debug, Clone)]
pub struct Info {
    /// The profile's public key (hex).
    pub public: String,
    /// The chat history in it (bytes of chat.db), 0: the key alone.
    pub db_bytes: u64,
}

fn chat_dir() -> Result<PathBuf, String> {
    crate::paths::chat().ok_or_else(|| "no folder for the chat".to_string())
}

/// This install's profile for a phone, with the saved rooms: what `export` writes, in memory.
pub(crate) fn for_phone(history: bool) -> Result<Vec<u8>, String> {
    let (mut f, _) = pack(history)?;
    f.rooms = crate::state_load().remove("rooms");
    // Each with its secret: the phone knows the others there by it, also with no history taken.
    for r in f.rooms.iter_mut().filter_map(|r| r.as_array_mut()).flatten() {
        if let Some(s) = r["room"].as_str().and_then(crate::chats::room_secret) {
            r["secret"] = s.into();
        }
    }
    serde_json::to_vec(&f).map_err(|e| e.to_string())
}

/// The key, and the chat history when `history`.
fn pack(history: bool) -> Result<(File, Info), String> {
    let dir = chat_dir()?;
    let key = std::fs::read_to_string(dir.join("chat.key")).map_err(|e| format!("no chat key: {e}"))?;
    let id = chat::Identity::from_secret_hex(&key).ok_or("the chat key is damaged")?;
    let mut db_bytes = 0;
    // STREAMER_DEBUG_PROFILE_NO_HISTORY: the history left out whatever was asked (spoiled).
    let history = history && std::env::var_os("STREAMER_DEBUG_PROFILE_NO_HISTORY").is_none();
    let db = if history && dir.join("chat.db").exists() {
        let tmp = dir.join("chat.db.export");
        // The copy goes whatever happens (a full disk left half of it behind).
        let bytes = chat::store::copy_db(&dir.join("chat.db"), &tmp).and_then(|_| std::fs::read(&tmp).map_err(|e| e.to_string()));
        let _ = std::fs::remove_file(&tmp);
        let bytes = bytes?;
        db_bytes = bytes.len() as u64;
        Some(base64::engine::general_purpose::STANDARD.encode(bytes))
    } else {
        None
    };
    // Its post-quantum key with it (members pinned it: a new one would leave the layer off).
    // STREAMER_DEBUG_PROFILE_NO_PQ: left out (the spoiled variant, as a profile from before 0.5).
    let pq = std::fs::read_to_string(chat::model::pq_path(&dir.join("chat.key"))).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && std::env::var_os("STREAMER_DEBUG_PROFILE_NO_PQ").is_none());
    let f = File { format: FORMAT.into(), version: 1, key: key.trim().to_string(), public: id.public(), db, pq, rooms: None };
    Ok((f, Info { public: id.public(), db_bytes }))
}

/// Writes this install's profile to `to`.
pub fn export(to: &Path, history: bool) -> Result<Info, String> {
    export_up_to(to, history, MAX_FILE)
}

fn export_up_to(to: &Path, history: bool, max: u64) -> Result<Info, String> {
    let (f, info) = pack(history)?;
    let text = serde_json::to_vec(&f).map_err(|e| e.to_string())?;
    // `read` would refuse it: said now, not on the new PC.
    if text.len() as u64 > max {
        return Err(TOO_BIG.into());
    }
    // Whole or nothing: a half-written profile is never left under the name asked for.
    // Next to it under its own name plus ".part" (not its extension swapped: "x.part" may be
    // someone's file).
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    if let Err(e) = std::fs::write(&part, text) {
        let _ = std::fs::remove_file(&part);
        return Err(e.to_string());
    }
    std::fs::rename(&part, to).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        e.to_string()
    })?;
    // It goes to another device: ours look for each other from now on.
    // (Not in a test: the state file is the real one there.)
    #[cfg(not(test))]
    crate::devices::mark();
    Ok(info)
}

/// Reads and checks a profile file: its key, and its history whole.
fn read(from: &Path) -> Result<(File, Option<Vec<u8>>), String> {
    let len = std::fs::metadata(from).map_err(|e| e.to_string())?.len();
    if len > MAX_FILE {
        return Err(NOT_A_PROFILE.into());
    }
    let text = std::fs::read(from).map_err(|e| e.to_string())?;
    // The version first: a newer file may be laid out another way.
    let head: Head = serde_json::from_slice(&text).map_err(|_| NOT_A_PROFILE)?;
    if head.format != FORMAT {
        return Err(NOT_A_PROFILE.into());
    }
    if head.version != 1 {
        return Err(NEWER.into());
    }
    let f: File = serde_json::from_slice(&text).map_err(|_| DAMAGED)?;
    let id = chat::Identity::from_secret_hex(&f.key).ok_or(DAMAGED)?;
    if id.public() != f.public {
        return Err(DAMAGED.into());
    }
    let db = match &f.db {
        Some(b) => Some(base64::engine::general_purpose::STANDARD.decode(b).map_err(|_| DAMAGED)?),
        None => None,
    };
    Ok((f, db))
}

/// Checks a profile file without taking it: whose it is, and how much history it holds.
pub fn check(from: &Path) -> Result<Info, String> {
    let (f, db) = read(from)?;
    Ok(Info { public: f.public, db_bytes: db.map_or(0, |d| d.len() as u64) })
}

/// Takes the profile at `from` for the next start: its files are put next to the current ones
/// ("*.import"); the app then starts again (`apply_staged` puts them in place).
pub fn import(from: &Path) -> Result<Info, String> {
    let dir = chat_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (f, db) = read(from)?;
    // From here on files are made ready: a failure takes them away again (only this one's:
    // a bad file picked does not touch one made ready before, review round 3).
    stage(&dir, f, db).inspect_err(|_| unstage())
}

fn stage(dir: &Path, f: File, db: Option<Vec<u8>>) -> Result<Info, String> {
    // STREAMER_DEBUG_PROFILE_NO_KEY: the key is not taken (the spoiled variant).
    let key = if std::env::var_os("STREAMER_DEBUG_PROFILE_NO_KEY").is_some() { None } else { Some(f.key.clone()) };
    let db_path = dir.join("chat.db.import");
    let _ = std::fs::remove_file(&db_path);
    // Without history: an empty store (the old one is another person's chats).
    // The post-quantum key: its own file, or a mark that there is none (the old one goes).
    // The mark first (a crash before it with a key staged kept the person before's key).
    std::fs::write(dir.join("chat.key.pq.import-none"), if f.pq.is_some() && key.is_some() { "0" } else { "1" }).map_err(|e| e.to_string())?;
    let pq_new = dir.join("chat.key.pq.import");
    let _ = std::fs::remove_file(&pq_new);
    if let (Some(pq), Some(_)) = (&f.pq, &key) {
        if !chat::Identity::pq_key_ok(pq) {
            return Err(DAMAGED.into());
        }
        std::fs::write(&pq_new, pq).map_err(|e| e.to_string())?;
    }
    // (The mark above: whether the profile has none; at the start the key here then goes, and a
    // retried start after a failure midway does not take the imported one for that.)
    let db_bytes = match &db {
        Some(bytes) => {
            std::fs::write(&db_path, bytes).map_err(|e| e.to_string())?;
            if let Err(e) = chat::store::check_db(&db_path) {
                let _ = std::fs::remove_file(&db_path);
                eprintln!("profile: its history is damaged: {e}");
                return Err(DAMAGED.into());
            }
            bytes.len() as u64
        }
        None => 0,
    };
    std::fs::write(dir.join("chat.db.import-none"), if db.is_none() { "1" } else { "0" }).map_err(|e| e.to_string())?;
    // The key last: it is what marks an import as ready.
    if let Some(k) = key {
        std::fs::write(dir.join("chat.key.import"), k).map_err(|e| e.to_string())?;
    } else {
        std::fs::write(dir.join("chat.key.import"), std::fs::read_to_string(dir.join("chat.key")).unwrap_or_default()).map_err(|e| e.to_string())?;
    }
    Ok(Info { public: f.public, db_bytes })
}

/// First thing at a start, before the chat key is read: an import waiting is put in place
/// (the old key and store kept as "*.before-import"). Waits up to 10 s for the app before to
/// let go of its store. Says what it did, if anything: true when it is another person's.
pub fn apply_staged() -> Option<Result<bool, String>> {
    let dir = crate::paths::chat()?;
    let key_new = dir.join("chat.key.import");
    if !key_new.exists() {
        return None;
    }
    Some(apply(&dir, &key_new))
}

fn apply(dir: &Path, key_new: &Path) -> Result<bool, String> {
    let key_text = std::fs::read_to_string(key_new).map_err(|e| e.to_string())?;
    let Some(new) = chat::Identity::from_secret_hex(&key_text) else {
        let _ = std::fs::remove_file(key_new);
        return Err("the imported key is damaged".into());
    };
    let db = dir.join("chat.db");
    let db_new = dir.join("chat.db.import");
    let none = std::fs::read_to_string(dir.join("chat.db.import-none")).is_ok_and(|s| s.trim() == "1");
    // The old ones kept under the time of this import: a second import (the right profile
    // after a wrong one) never overwrites the first backup.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let backup = |name: &str| dir.join(format!("{name}.before-import-{stamp}"));
    // Before anything changes: the old key kept and the new one written aside, or nothing
    // changes (a full disk lost the old person for good, review round 6); the import waits for
    // the next start. Whole or nothing: a crash midway never leaves an empty key.
    let key = dir.join("chat.key");
    let before = std::fs::read_to_string(&key).ok().and_then(|k| chat::Identity::from_secret_hex(&k));
    if key.exists() {
        std::fs::copy(&key, backup("chat.key")).map_err(|e| format!("the old key could not be kept: {e}"))?;
    }
    let tmp = dir.join("chat.key.new");
    if let Err(e) = std::fs::write(&tmp, key_text.trim()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    // The store next (it may still be held by the app that is quitting): moved aside whole.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    if db.exists() && (db_new.exists() || none) {
        let old = backup("chat.db");
        loop {
            match std::fs::rename(&db, &old) {
                Ok(()) => break,
                Err(e) if std::time::Instant::now() < deadline => {
                    let _ = e;
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                Err(e) => return Err(format!("the chat store is busy: {e}")),
            }
        }
        // Its write-ahead log belongs to the old store: never replayed onto the new one.
        for x in ["chat.db-wal", "chat.db-shm"] {
            let p = dir.join(x);
            if p.exists() {
                let _ = std::fs::rename(&p, backup(x));
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    if db_new.exists() {
        std::fs::rename(&db_new, &db).map_err(|e| e.to_string())?;
    }
    // The post-quantum key with the key: the profile's, or none (made anew at this start: the
    // one here was the person before's, never to be bound to another key).
    let pq = chat::model::pq_path(&key);
    if pq.exists() {
        std::fs::copy(&pq, backup("chat.key.pq")).map_err(|e| format!("the old key could not be kept: {e}"))?;
    }
    let pq_new = dir.join("chat.key.pq.import");
    let pq_none = std::fs::read_to_string(dir.join("chat.key.pq.import-none")).is_ok_and(|s| s.trim() == "1");
    if pq_new.exists() {
        std::fs::rename(&pq_new, &pq).map_err(|e| e.to_string())?;
    } else if pq_none && pq.exists() {
        std::fs::remove_file(&pq).map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &key).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(key_new);
    let _ = std::fs::remove_file(dir.join("chat.db.import-none"));
    let _ = std::fs::remove_file(dir.join("chat.key.pq.import-none"));
    prune_backups(dir, KEEP_BACKUPS);
    Ok(before.is_none_or(|b| b.public() != new.public()))
}

/// Backups kept of each kind (`*.before-import-<time>`): they hold old secret keys and whole
/// histories, so not every import's for ever (review round 2). The oldest (the person before
/// any import) and the newest stay (review round 3: a third wrong import lost the first).
const KEEP_BACKUPS: usize = 2;

/// Of each kind, the oldest backup and the newest `keep - 1` stay.
fn prune_backups(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut by_kind: std::collections::HashMap<String, Vec<(u64, PathBuf)>> = Default::default();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if let Some((kind, stamp)) = name.split_once(".before-import-") {
            if let Ok(t) = stamp.parse::<u64>() {
                by_kind.entry(kind.to_string()).or_default().push((t, e.path()));
            }
        }
    }
    for (_, mut v) in by_kind {
        if v.len() <= keep.max(1) {
            continue;
        }
        // Newest first; the oldest (last) always stays.
        v.sort_by(|a, b| b.0.cmp(&a.0));
        let oldest = v.pop();
        for (_, p) in v.into_iter().skip(keep.saturating_sub(1)) {
            let _ = std::fs::remove_file(p);
        }
        drop(oldest);
    }
}

/// An import made ready but not taken (the restart failed): its files go, the current
/// profile stays.
pub fn unstage() {
    let Some(dir) = crate::paths::chat() else { return };
    for x in ["chat.key.import", "chat.db.import", "chat.db.import-none", "chat.key.pq.import", "chat.key.pq.import-none"] {
        let _ = std::fs::remove_file(dir.join(x));
    }
}

/// The argument of a start made by the app itself: it waits for the quitting app to let go.
pub const RESTART_ARG: &str = "--restart";

/// Starts the app again (after an import); the caller quits right after.
pub fn restart() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe).arg(RESTART_ARG).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_backups_stay() {
        let d = chat::test_folder::Folder::new("prune");
        for t in [5, 9, 7] {
            std::fs::write(d.join(format!("chat.key.before-import-{t}")), "k").unwrap();
            std::fs::write(d.join(format!("chat.db.before-import-{t}")), "d").unwrap();
        }
        std::fs::write(d.join("chat.key"), "keep me").unwrap();
        prune_backups(&d, 2);
        let mut left: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        left.sort();
        // The oldest (5) and the newest (9) of each kind.
        assert_eq!(left, ["chat.db.before-import-5", "chat.db.before-import-9", "chat.key", "chat.key.before-import-5", "chat.key.before-import-9"]);
    }

    #[test]
    fn export_then_import_moves_the_key_and_history() {
        let base = chat::test_folder::Folder::new("profile");
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let id = chat::Identity::load_or_create(&a.join("chat.key")).unwrap();
        {
            let s = chat::SqliteStore::open(&a.join("chat.db")).unwrap();
            drop(s);
        }
        // The functions read the folder from STREAMER_CHAT_DIR: one test at a time here.
        std::env::set_var("STREAMER_CHAT_DIR", &a);
        let file = base.join("p.backseat-profile");
        let info = export(&file, true).unwrap();
        assert_eq!(info.public, id.public());
        assert!(info.db_bytes > 0);
        assert_eq!(check(&file).unwrap().public, id.public());
        // "New PC": another key there already.
        let other = chat::Identity::load_or_create(&b.join("chat.key")).unwrap();
        assert_ne!(other.public(), id.public());
        std::env::set_var("STREAMER_CHAT_DIR", &b);
        import(&file).unwrap();
        // Not yet: the key of a running app stays.
        assert_eq!(chat::Identity::load_or_create(&b.join("chat.key")).unwrap().public(), other.public());
        assert!(apply_staged().unwrap().unwrap(), "another person");
        assert_eq!(chat::Identity::load_or_create(&b.join("chat.key")).unwrap().public(), id.public());
        chat::store::check_db(&b.join("chat.db")).unwrap();
        assert!(std::fs::read_dir(&b).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("chat.key.before-import-")));
        assert!(apply_staged().is_none());
        import(&file).unwrap();
        assert!(!apply_staged().unwrap().unwrap(), "the same one again");
        // One that could not be taken back in is not written.
        assert_eq!(export_up_to(&base.join("big"), true, 1000).unwrap_err(), TOO_BIG);
        assert!(!base.join("big").exists());
        // Not a profile, and a damaged one, are refused; a newer one says so, however it is
        // laid out.
        std::fs::write(base.join("x"), b"{}").unwrap();
        assert_eq!(check(&base.join("x")).unwrap_err(), NOT_A_PROFILE);
        std::fs::write(base.join("z"), br#"{"format":"backseat-profile","version":2,"keys":[]}"#).unwrap();
        assert_eq!(check(&base.join("z")).unwrap_err(), NEWER);
        let mut f: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        f["public"] = serde_json::Value::String("00".repeat(32));
        std::fs::write(base.join("y"), f.to_string()).unwrap();
        assert_eq!(check(&base.join("y")).unwrap_err(), DAMAGED);
        std::env::remove_var("STREAMER_CHAT_DIR");
    }
}
