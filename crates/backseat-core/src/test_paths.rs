//! `media::paths` as this crate's tests see it: what would be in the person's own folder is in
//! one of the tests' own. Those that join a room open the chat, and must never find the real
//! key and messages. The folder is emptied by the first test of a run that asks for it.

use std::path::PathBuf;
use std::sync::OnceLock;

/// The tests' folder.
fn ours() -> &'static PathBuf {
    static OURS: OnceLock<PathBuf> = OnceLock::new();
    OURS.get_or_init(|| {
        let dir = std::env::temp_dir().join("backseat-test-core");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder for the tests");
        dir
    })
}

fn kept_apart(path: Option<PathBuf>) -> Option<PathBuf> {
    let own = media::paths::logs().parent()?.to_path_buf();
    let path = path?;
    let Ok(rest) = path.strip_prefix(&own) else { return Some(path) };
    Some(ours().join(rest))
}

pub fn state() -> Option<PathBuf> {
    kept_apart(media::paths::state())
}

pub fn file_rights() -> Option<PathBuf> {
    kept_apart(media::paths::file_rights())
}

pub fn chat() -> Option<PathBuf> {
    kept_apart(media::paths::chat())
}

pub fn places() -> Option<PathBuf> {
    kept_apart(media::paths::places())
}

pub fn come_back() -> Option<PathBuf> {
    kept_apart(media::paths::come_back())
}

/// Not where a real update is downloaded: the tests' installers are made up.
pub fn updates() -> PathBuf {
    ours().join("updates")
}

#[test]
fn the_persons_files_are_out_of_reach() {
    let own = media::paths::logs().parent().unwrap().to_path_buf();
    for p in [state(), file_rights(), chat(), places(), come_back()].into_iter().flatten() {
        assert!(!p.starts_with(&own), "{}", p.display());
    }
    assert_eq!(kept_apart(Some(own.join("a").join("b"))), Some(ours().join("a").join("b")));
}
