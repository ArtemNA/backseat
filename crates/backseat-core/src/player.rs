//! The chat's player (0.5): one sound or video file at a time, played in a video process of
//! its own (a fault in a decoder ends only that process), its picture in a window over the
//! app's, placed by the UI; its sound its own. Only a file that is a sound or video container
//! inside is played (`chat::files::media_file`): a program named "clip.mp4" is not.

use media::videoproc::{Remote, VideoWindow};
use std::path::Path;
use std::sync::{Arc, Mutex};

struct Playing {
    remote: Arc<Remote>,
    name: String,
}

fn current() -> &'static Mutex<Option<Playing>> {
    static P: Mutex<Option<Playing>> = Mutex::new(None);
    &P
}

/// What the UI shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerView {
    pub name: String,
    pub pos_ms: u64,
    pub dur_ms: u64,
    pub playing: bool,
    pub ended: bool,
    pub has_video: bool,
    pub error: Option<String>,
    /// No report from its process yet (it starts).
    pub starting: bool,
}

/// Plays `path` (shown as `name`) over the app's window `parent`; the one playing before
/// stops. Reads the file's first bytes: off the UI thread.
pub fn open(parent: isize, path: &Path, name: &str) -> Result<(), String> {
    // STREAMER_DEBUG_PLAY_ANY: by the name only (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_PLAY_ANY").is_none() && !chat::files::media_file(path) {
        return Err("not a sound or video file inside".into());
    }
    close();
    let remote = Remote::start_file(parent, name, &path.to_string_lossy());
    // Hidden until it is known to have a picture (a sound file has none) and the UI places it.
    VideoWindow::Remote(remote.clone()).set_hidden(true);
    eprintln!("player: playing {}", crate::api::loggable(&name));
    *current().lock().unwrap() = Some(Playing { remote, name: name.into() });
    crate::chats::bump();
    Ok(())
}

/// Stops and closes the player.
pub fn close() {
    let p = current().lock().unwrap().take();
    if let Some(p) = p {
        eprintln!("player: closed");
        VideoWindow::Remote(p.remote).close();
        crate::chats::bump();
    }
}

/// A button: "play", "pause", "seek" (ms), "volume" (0..2).
pub fn control(what: &str, value: f64) {
    if let Some(p) = current().lock().unwrap().as_ref() {
        p.remote.file_control(what, value);
    }
}

/// Where its picture goes (window pixels of the app's window), or hidden (None).
pub fn place(rect: Option<(i32, i32, i32, i32)>) {
    if let Some(p) = current().lock().unwrap().as_ref() {
        let w = VideoWindow::Remote(p.remote.clone());
        match rect {
            Some(r) => {
                w.place(Some(r));
                w.set_hidden(false);
            }
            None => w.set_hidden(true),
        }
    }
}

/// The player now, if one is open.
pub fn view() -> Option<PlayerView> {
    let g = current().lock().unwrap();
    let p = g.as_ref()?;
    let failed = p.remote.failed.load(std::sync::atomic::Ordering::SeqCst);
    Some(match p.remote.playback() {
        Some(b) => PlayerView { name: p.name.clone(), pos_ms: b.pos_ms, dur_ms: b.dur_ms, playing: b.playing, ended: b.ended, has_video: b.has_video, error: b.error.or_else(|| failed.then(|| "the player stopped".to_string())), starting: false },
        None => PlayerView { name: p.name.clone(), starting: !failed, error: failed.then(|| "the player stopped".to_string()), ..Default::default() },
    })
}
