//! Who may send us files that come by themselves (0.5): nothing comes on its own until the
//! user allows it, for a person (by their chat key: on every server and in direct
//! connections), for a room (a direct connection counts as a room of its own: its pair), and
//! a "no" for a person, a room, a whole server or everyone beats any "yes". A "no" stops only files
//! that would come by themselves; "Download" for one file stays (the user's call, 2026-12-08).
//! What comes by itself once allowed: pictures up to 5 MB (`chat::files::AUTO_IMAGE`).
//!
//! Kept in file-rights.json next to the state file (not in it: the UI writes that one whole).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// What a right is about.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// A person, by their chat key (hex).
    Person(String),
    /// A room: "<server>|<code>", or a direct connection's pair ("pair:...").
    Room(String),
    /// Every room of a server (its address).
    Server(String),
    /// Everyone, everywhere, direct connections too: only ever a "no" (the switch in the settings).
    Everyone,
}

impl Scope {
    fn key(&self) -> String {
        match self {
            Scope::Person(k) => format!("person:{k}"),
            Scope::Room(r) => format!("room:{r}"),
            Scope::Server(s) => format!("server:{s}"),
            Scope::Everyone => "everyone:".into(),
        }
    }

    fn from_key(k: &str) -> Option<Self> {
        let (kind, v) = k.split_once(':')?;
        match kind {
            "person" => Some(Scope::Person(v.into())),
            "room" => Some(Scope::Room(v.into())),
            "server" => Some(Scope::Server(v.into())),
            "everyone" => Some(Scope::Everyone),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Right {
    Allow,
    Deny,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    rights: BTreeMap<String, Right>,
    /// A name to show for each scope (a person's name, a room's title) as it was when set.
    #[serde(default)]
    names: BTreeMap<String, String>,
}

fn store() -> &'static Mutex<File> {
    static S: OnceLock<Mutex<File>> = OnceLock::new();
    S.get_or_init(|| {
        chat::ui_thread::disk("reading the file rights");
        // A few tries: an antivirus may hold it a moment at the start.
        let read = |p: &std::path::Path| {
            let mut r = std::fs::read(p);
            for _ in 0..3 {
                match &r {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        r = std::fs::read(p);
                    }
                    _ => break,
                }
            }
            r
        };
        let f = match crate::paths::file_rights().and_then(|p| match read(&p) {
            Ok(b) => Some((p, b)),
            // There but not readable now (locked): never written over this run, its "no"s with
            // it (round 2 of the 0.5 review).
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("files: the rights file does not read ({e}); kept as it is, changes hold until the app quits");
                NO_SAVE.store(true, std::sync::atomic::Ordering::SeqCst);
                None
            }
            Err(_) => None,
        }) {
            None => File::default(),
            Some((p, b)) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                // A damaged file is kept aside (its "no"s with it), never written over quietly.
                eprintln!("files: the rights file does not read ({e}); kept aside, starting empty");
                let _ = std::fs::copy(&p, p.with_extension("json.damaged"));
                File::default()
            }),
        };
        Mutex::new(f)
    })
}

/// The rights file was there but did not read: not written this run.
static NO_SAVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn save(f: &File) {
    if NO_SAVE.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let Some(p) = crate::paths::file_rights() else { return };
    chat::ui_thread::disk("writing the file rights");
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let Ok(text) = serde_json::to_vec_pretty(f) else { return };
    // Whole or nothing: a temp file, then a rename over the old one.
    let tmp = p.with_extension("json.tmp");
    let r = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &p));
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        eprintln!("files: the rights could not be kept ({e}): they hold until the app quits");
    }
}

/// `set` off this thread, after those asked before: two quick clicks end as the last one.
pub fn change(scope: Scope, right: Option<Right>, name: String) -> std::sync::mpsc::Receiver<()> {
    crate::queue::add(crate::queue::Group::FileRights, move || set(&scope, right, &name))
}

/// Sets (or with None, takes away) a right; `name` is shown with it in the list.
fn set(scope: &Scope, right: Option<Right>, name: &str) {
    let mut f = store().lock().unwrap();
    let k = scope.key();
    match right {
        Some(r) => {
            f.rights.insert(k.clone(), r);
            if !name.is_empty() {
                f.names.insert(k, name.chars().take(80).collect());
            }
        }
        None => {
            f.rights.remove(&k);
            f.names.remove(&k);
        }
    }
    // Written with the lock let go: menus drawn meanwhile ask for a right. (One writer: `change`.)
    let now = f.clone();
    drop(f);
    save(&now);
    eprintln!("files: {} {}", scope.key().split(':').next().unwrap_or(""), match right {
        Some(Right::Allow) => "allowed",
        Some(Right::Deny) => "denied",
        None => "back to asking",
    });
    crate::chats::bump();
}

/// The right set for exactly this scope, if any.
pub fn get(scope: &Scope) -> Option<Right> {
    store().lock().unwrap().rights.get(&scope.key()).copied()
}

/// Every right set: (scope, right, the name shown with it).
pub fn list() -> Vec<(Scope, Right, String)> {
    let f = store().lock().unwrap();
    f.rights.iter().filter_map(|(k, r)| Some((Scope::from_key(k)?, *r, f.names.get(k).cloned().unwrap_or_default()))).collect()
}

/// Whether a file from `author` in room `room` (its scope: `room_scope`) on server `server`
/// comes by itself: a "no" anywhere stops it; else a "yes" for the person or the room lets it.
pub fn auto_ok(author: &str, room_scope: Option<&str>, server: Option<&str>) -> bool {
    // STREAMER_DEBUG_FILES_AUTO_ALWAYS: as before 0.5, pictures always come (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_FILES_AUTO_ALWAYS").is_some() {
        return true;
    }
    let f = store().lock().unwrap();
    decide(&f.rights, author, room_scope, server)
}

fn decide(rights: &BTreeMap<String, Right>, author: &str, room_scope: Option<&str>, server: Option<&str>) -> bool {
    let person = rights.get(&Scope::Person(author.into()).key()).copied();
    let room = room_scope.and_then(|r| rights.get(&Scope::Room(r.into()).key()).copied());
    let server = server.and_then(|s| rights.get(&Scope::Server(s.into()).key()).copied());
    let everyone = rights.get(&Scope::Everyone.key()).copied();
    // STREAMER_DEBUG_FILES_ALLOW_WINS: a "yes" beats a "no" (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_FILES_ALLOW_WINS").is_some() {
        return person == Some(Right::Allow) || room == Some(Right::Allow);
    }
    if [person, room, server, everyone].contains(&Some(Right::Deny)) {
        return false;
    }
    person == Some(Right::Allow) || room == Some(Right::Allow)
}

/// A saved room's scope ("<server>|<code>"), as the UI knows it.
pub fn room_scope_of(server: &str, room: &str) -> String {
    format!("{}|{room}", crate::built_in().unwrap_or(server))
}

/// A room's scope for chat room `room` (a room code, or "direct"): "<server>|<code>", or the
/// direct connection's pair; None while not known (a direct connection whose other side has
/// not proved its key yet).
pub fn room_scope(room: &str) -> Option<String> {
    if room == "direct" {
        return crate::chats::direct_pair();
    }
    Some(format!("{}|{room}", crate::server_of_room(room).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rights(v: &[(Scope, Right)]) -> BTreeMap<String, Right> {
        v.iter().map(|(s, r)| (s.key(), *r)).collect()
    }

    #[test]
    fn nothing_comes_by_itself_until_allowed() {
        assert!(!decide(&rights(&[]), "k", Some("s|r"), Some("s")));
    }

    #[test]
    fn a_person_or_a_room_allowed() {
        assert!(decide(&rights(&[(Scope::Person("k".into()), Right::Allow)]), "k", Some("s|r"), Some("s")));
        assert!(decide(&rights(&[(Scope::Room("s|r".into()), Right::Allow)]), "k", Some("s|r"), Some("s")));
        // Another person, another room: not.
        assert!(!decide(&rights(&[(Scope::Person("x".into()), Right::Allow)]), "k", Some("s|r"), Some("s")));
        assert!(!decide(&rights(&[(Scope::Room("s|x".into()), Right::Allow)]), "k", Some("s|r"), Some("s")));
    }

    #[test]
    fn a_no_beats_a_yes() {
        let allow_person = (Scope::Person("k".into()), Right::Allow);
        assert!(!decide(&rights(&[allow_person.clone(), (Scope::Room("s|r".into()), Right::Deny)]), "k", Some("s|r"), Some("s")));
        assert!(!decide(&rights(&[allow_person.clone(), (Scope::Server("s".into()), Right::Deny)]), "k", Some("s|r"), Some("s")));
        assert!(!decide(&rights(&[(Scope::Room("s|r".into()), Right::Allow), (Scope::Person("k".into()), Right::Deny)]), "k", Some("s|r"), Some("s")));
    }

    #[test]
    fn a_no_to_everyone_is_for_direct_connections_too() {
        let all = rights(&[(Scope::Everyone, Right::Deny), (Scope::Person("k".into()), Right::Allow), (Scope::Room("pair:12".into()), Right::Allow)]);
        for (room, server) in [(Some("s|r"), Some("s")), (Some("pair:12"), None), (None, None)] {
            assert!(!decide(&all, "k", room, server));
        }
    }

    #[test]
    fn scopes_round_trip() {
        for s in [Scope::Person("ab".into()), Scope::Room("ws://h:1/ws|CODE".into()), Scope::Room("pair:12".into()), Scope::Server("ws://h:1/ws".into()), Scope::Everyone] {
            assert_eq!(Scope::from_key(&s.key()), Some(s));
        }
    }
}
