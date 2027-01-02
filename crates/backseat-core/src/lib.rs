//! What the app does apart from drawing its window: rooms, the direct connection (beta),
//! streaming and watching, short codes, the state file and updates. The UI (app-gpui)
//! calls these and shows `snapshot` once a second; a sampler thread keeps the numbers.
//! Video goes to each viewer's own native window, never through the UI (decision D4).

pub mod api;
pub mod chats;
pub mod come_back;
pub mod games;
pub mod hidden;
pub mod idle;
pub mod profile;
pub mod queue;
pub mod dm_direct;
pub mod file_rights;
pub mod player;
mod preview;
mod push;
pub mod steady;
pub mod stills;
pub mod devices;
pub mod add_phone;
pub use media::group;
pub use media::session::{OLD_VERSION, RELAY_NO_STREAM};

/// `go_live`'s refusal: everyone connected here is over a relay that takes no streams.
pub const NOBODY_TO_STREAM: &str = "nobody here has a direct connection with you, and the relay server takes no streams";
pub use preview::{is_youtube, link_host};
pub mod sampler;
pub mod update;
#[cfg(not(test))]
use media::paths;
#[cfg(test)]
#[path = "test_paths.rs"]
mod paths;

use media::config::{Codec, HostConfig, IceConfig, Quality, Source, VideoMode, ViewerConfig};
use media::session::{Event, Session};
use media::since::Began;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct App {
    pub session: Mutex<Option<Arc<Session>>>,
    /// Last error worth showing, cleared when read.
    pub notice: Mutex<Option<String>>,
    /// An invite link (backseat://join/CODE) to open, from the command line or from a
    /// later start; cleared when read.
    pub link: Mutex<Option<String>>,
    pub sampler: sampler::Sampler,
    /// Closing the main window hides it in the tray (the default) instead of quitting.
    pub close_to_tray: std::sync::atomic::AtomicBool,
    /// The release found by the last check, for `install_update`.
    pub release: Mutex<Option<update::Release>>,
    /// Key of the open room in the saved places (`resume_key`).
    joined: Mutex<Option<String>>,
    /// Rooms switched away from while watching, streaming or in voice there: still connected, their
    /// video hidden, until opened again. By `resume_key`. Only one room watches or streams
    /// at a time (`quiet_background`).
    background: Mutex<Vec<(String, Arc<Session>)>>,
    /// The server lost our place (its connection broke for longer than it keeps one): we
    /// join the same room again (`rejoin`).
    rejoining: std::sync::atomic::AtomicBool,
    /// Why that does not go on: `Snapshot::asks`.
    rejoin_asks: Mutex<Option<group::Another>>,
    /// Left on purpose meanwhile: the rejoin stops (it joined again within 2 s, after Leave).
    rejoin_cancelled: std::sync::atomic::AtomicBool,
    /// The direct connection (beta) and our name in it, while there is one.
    direct: Mutex<Option<(Arc<media::direct::Control>, String)>>,
    /// Microphone off, sound off: kept across voice joins and rooms, as in other voice apps.
    voice_prefs: Mutex<(bool, bool)>,
    /// Held while `voice_prefs` is applied to a room's voice (`apply_voice_prefs`).
    voice_applying: Mutex<()>,
    voice_settings: Mutex<VoiceSettings>,
    /// "Hear yourself" in the settings, while on.
    mic_test: Mutex<Option<media::mictest::MicTest>>,
    /// The microphone and its processing the running voice was built with (`rebuild_key`).
    voice_built: Mutex<Option<(Option<String>, media::voice::DspConfig)>>,
    /// The rejoin after a settings change: its number (a newer one takes over) and whether
    /// the voice was left meanwhile (it must not come back).
    rejoin: Mutex<(u64, bool)>,
    /// The room whose voice a settings change is rejoining, while it does, and that rejoin's
    /// number (`rejoin`): an earlier one that ends later leaves the mark. Taken before
    /// `voice_joining`, both before `background`.
    voice_rejoining: Mutex<Option<(u64, Arc<Session>)>>,
    /// Rooms whose voice the user is joining (the microphone opening): busy meanwhile, as a
    /// room with a voice (switched away from, it stays in the background, not closed).
    voice_joining: Mutex<Vec<Arc<Session>>>,
    /// The saved rooms (`keep_rooms`): each stays connected in the background (signaling and
    /// chat links, no media) while not open. Empty: rooms switched away from idle close, as
    /// before.
    kept: Mutex<Vec<KeptRoom>>,
    /// Kept rooms left on purpose (Leave): not joined in the background until opened again.
    left_rooms: Mutex<std::collections::HashSet<String>>,
    /// Kept rooms with a background-join thread (one per room).
    bg_joining: Mutex<std::collections::HashSet<String>>,
    /// Places being joined right now (a background attempt or the open room's join): one
    /// join per place at a time, without one room's slow server holding up the others.
    joining_keys: Mutex<std::collections::HashSet<String>>,
    /// `left_rooms` was read from the state file.
    left_loaded: std::sync::atomic::AtomicBool,
    /// Raised by `keep_rooms`: background threads waiting before another try go at once.
    keep_gen: std::sync::atomic::AtomicU64,
    /// The place `rejoin` is joining again, while it runs (a Leave meanwhile marks it left).
    rejoin_key: Mutex<Option<String>>,
    /// The number of the newest `rejoin`: an earlier one still waiting between tries stops.
    rejoin_gen: std::sync::atomic::AtomicU64,
    /// The app is quitting: no room joins in the background any more.
    quitting: std::sync::atomic::AtomicBool,
    /// A direct connection made from a private chat: the room open before it (its place's
    /// key), kept in the background meanwhile and opened again when it ends.
    direct_return: Mutex<Option<String>>,
    /// What to start again after a lost connection or a restart (`come_back`).
    come_back: come_back::ComeBack,
}

/// A saved room to keep connected (`keep_rooms`).
#[derive(Clone, Debug, PartialEq)]
pub struct KeptRoom {
    pub server: String,
    pub room: String,
    pub name: String,
    pub title: Option<String>,
}

impl KeptRoom {
    fn key(&self) -> String {
        resume_key(built_in().unwrap_or(&self.server), &self.room, &self.name)
    }
}

/// STREAMER_DEBUG_NO_KEEP_ROOMS: saved rooms are not kept connected (the spoiled variant:
/// an idle room switched away from closes, and coming back joins again).
fn keep_off() -> bool {
    std::env::var_os("STREAMER_DEBUG_NO_KEEP_ROOMS").is_some()
}

/// Reads the rooms left on purpose from the state file, once.
fn load_left(app: &App) {
    if app.left_loaded.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let st = state_load();
    let keys = st.get("leftRooms").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default();
    app.left_rooms.lock().unwrap().extend(keys);
}

/// Marks a kept room left on purpose (`left`), or opened again; saved, so a restart keeps it.
fn set_left(app: &App, key: &str, left: bool) {
    load_left(app);
    {
        let mut l = app.left_rooms.lock().unwrap();
        let changed = if left { l.insert(key.to_string()) } else { l.remove(key) };
        if !changed {
            return;
        }
    }
    // The list as it is once ours is the turn to write: of two at once the last has both.
    state_update(|st| {
        let keys = app.left_rooms.lock().unwrap().iter().cloned().map(serde_json::Value::String).collect();
        st.insert("leftRooms".into(), serde_json::Value::Array(keys));
    });
}

/// Takes `key` for a join (one per place at a time); false when one runs.
fn take_join(app: &App, key: &str) -> bool {
    app.joining_keys.lock().unwrap().insert(key.to_string())
}

/// Gives `key` back when dropped (`take_join`).
struct JoinTurn<'a>(&'a App, String);
impl Drop for JoinTurn<'_> {
    fn drop(&mut self) {
        self.0.joining_keys.lock().unwrap().remove(&self.1);
    }
}

/// Whether the room of `key` is one of the saved rooms kept connected.
fn is_kept(app: &App, key: &str) -> bool {
    !keep_off() && !app.quitting.load(std::sync::atomic::Ordering::SeqCst) && !app.left_rooms.lock().unwrap().contains(key) && app.kept.lock().unwrap().iter().any(|k| k.key() == key)
}

/// Whether the room of `key` is open, or being opened by the user, under another name (an invite
/// into a saved room while the program starts). A second place there in the background took the
/// room's chat over, and the open one had no chat and no voice (2026-12-27).
fn open_as_another(app: &App, key: &str) -> bool {
    let place = |k: &str| k.splitn(3, '|').take(2).map(String::from).collect::<Vec<_>>();
    let other = |k: &String| k != key && place(k) == place(key);
    // Each lock alone. The joins of the background are not the user's.
    let bg = app.bg_joining.lock().unwrap().clone();
    let joining = app.joining_keys.lock().unwrap().iter().any(|k| other(k) && !bg.contains(k));
    joining || app.joined.lock().unwrap().as_ref().is_some_and(other)
}

/// The saved rooms, from the UI: each one not open is kept connected in the background (and
/// joined there now if it is not). A background room no longer saved is left.
pub fn keep_rooms(app: &Arc<App>, rooms: Vec<KeptRoom>) {
    load_left(app);
    let changed = {
        let mut kept = app.kept.lock().unwrap();
        let changed = kept.iter().map(KeptRoom::key).collect::<Vec<_>>() != rooms.iter().map(KeptRoom::key).collect::<Vec<_>>();
        *kept = rooms.clone();
        changed
    };
    if keep_off() {
        return;
    }
    let keys: Vec<String> = rooms.iter().map(KeptRoom::key).collect();
    // Marks of rooms no longer saved go (renamed, removed).
    let stale: Vec<String> = app.left_rooms.lock().unwrap().iter().filter(|k| !keys.contains(k)).cloned().collect();
    for k in stale {
        set_left(app, &k, false);
    }
    // Only a change of the list wakes the waiting threads (a room added again comes at once;
    // every open of a room does not restart their backoff).
    if changed {
        app.keep_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let gone: Vec<(String, Arc<Session>)> = {
        let mut bg = app.background.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *bg).into_iter().partition(|(k, s)| !keys.contains(k) && !s.busy());
        *bg = keep;
        gone
    };
    for (k, s) in gone {
        eprintln!("rooms: {} no longer saved; left", s.room);
        leave_off_thread(Some(&k.clone()), move || {
            s.leave();
            save_place(&k, None);
        });
    }
    for r in rooms {
        join_background(app, r, std::time::Duration::ZERO);
    }
}

/// Joins a kept room in the background after `after` (unless it is open, in the background
/// or has a thread for it already); while that fails and it is still kept, again after 10 s,
/// then twice as long each time up to 5 min. Each attempt takes only its own place
/// (`take_join`), so a room on a dead server does not hold up opening another.
fn join_background(app: &Arc<App>, r: KeptRoom, after: std::time::Duration) {
    let key = r.key();
    let present = {
        let key = key.clone();
        move |a: &App| a.joined.lock().unwrap().as_deref() == Some(key.as_str()) || a.background.lock().unwrap().iter().any(|(k, _)| *k == key) || open_as_another(a, &key)
    };
    if !is_kept(app, &key) || present(app) || !app.bg_joining.lock().unwrap().insert(key.clone()) {
        return;
    }
    let a = app.clone();
    std::thread::spawn(move || {
        struct Done(Arc<App>, String);
        impl Drop for Done {
            fn drop(&mut self) {
                self.0.bg_joining.lock().unwrap().remove(&self.1);
            }
        }
        let _done = Done(a.clone(), key.clone());
        std::thread::sleep(after);
        let server = built_in().unwrap_or(&r.server).to_string();
        let mut wait = std::time::Duration::from_secs(10);
        let mut last_error = String::new();
        for attempt in 1.. {
            if !is_kept(&a, &key) || present(&a) {
                return;
            }
            // The open room's join of this place runs: it takes it (and installs it).
            if !take_join(&a, &key) {
                std::thread::sleep(std::time::Duration::from_secs(1));
                continue;
            }
            let turn = JoinTurn(&a, key.clone());
            if !is_kept(&a, &key) || present(&a) {
                return;
            }
            // Our Leave of this room (a rename, say) reaches the server first.
            wait_left(&key);
            let t = std::time::Instant::now();
            // STREAMER_DEBUG_BG_JOIN_LOCKED: the attempt holds the one-join lock, as at first
            // (the spoiled variant: a slow server held up opening any other room).
            let _all = std::env::var_os("STREAMER_DEBUG_BG_JOIN_LOCKED").map(|_| JOINING.lock().unwrap_or_else(|e| e.into_inner()));
            match Session::join_resuming(&server, &r.room, &r.name, r.title.as_deref(), saved_places().remove(&key), hidden::wanted(&r.room)) {
                Ok((s, events)) => {
                    // Still wanted (not removed, renamed or the app quitting meanwhile): kept.
                    let mut kept = is_kept(&a, &key) && !present(&a);
                    if kept {
                        let (w, k) = (Arc::downgrade(&a), key.clone());
                        chats::attach_while(&s, &r.name, move || w.upgrade().is_some_and(|a| !open_as_another(&a, &k)));
                        kept = !open_as_another(&a, &key);
                    }
                    if kept {
                        save_place(&key, s.resume());
                        a.background.lock().unwrap().push((key.clone(), s.clone()));
                    }
                    drop(turn);
                    if !kept {
                        eprintln!("rooms: {} not wanted any more after its background join; left", r.room);
                        s.leave();
                        save_place(&key, None);
                        return;
                    }
                    eprintln!("rooms: {} connected in the background in {} ms (attempt {attempt})", r.room, t.elapsed().as_millis());
                    watch_events(&a, &s, events, r.room.clone());
                    return;
                }
                Err(e) => {
                    drop(turn);
                    // Said once per kind of failure, not every round.
                    if e != last_error {
                        eprintln!("rooms: {} not connected in the background: {e}; trying again later", r.room);
                        last_error = e;
                    }
                    // In steps: a change of the saved rooms (the room added again, say) ends the
                    // wait and starts the backoff over.
                    let gen = a.keep_gen.load(std::sync::atomic::Ordering::SeqCst);
                    let t = std::time::Instant::now();
                    // Something is to come back there: tried more often.
                    while t.elapsed() < if come_back::waits_for(&a, &key) { wait.min(std::time::Duration::from_secs(5)) } else { wait } && a.keep_gen.load(std::sync::atomic::Ordering::SeqCst) == gen {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                    wait = if a.keep_gen.load(std::sync::atomic::Ordering::SeqCst) == gen { (wait * 2).min(std::time::Duration::from_secs(300)) } else { std::time::Duration::from_secs(10) };
                }
            }
        }
    });
}

/// Runs a closure on the UI's main thread; set by the UI at start (tests use it).
pub static ON_MAIN: std::sync::OnceLock<Box<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>> = std::sync::OnceLock::new();

/// Whether this is a test run (STREAMER_APP_* variables set).
pub fn testing() -> bool {
    std::env::vars().any(|(k, _)| k.starts_with("STREAMER_APP_"))
}

/// Places this app holds on servers, saved so a new start after a crash, a forced close or
/// an update takes its own place back instead of joining as a second copy of the same
/// person (the server keeps a place 20 s for a broken connection). Key: server, room, name.
fn resume_key(server: &str, room: &str, name: &str) -> String {
    format!("{server}|{room}|{name}")
}

fn saved_places() -> std::collections::HashMap<String, protocol::Resume> {
    paths::places().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Saves (Some) or forgets (None) the place for `key`.
fn save_place(key: &str, place: Option<protocol::Resume>) {
    // One at a time (rooms are left on threads of their own, side by side), and written whole
    // or not at all (a quit while writing left a cut file: every place lost).
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = paths::places() else { return };
    let mut all = saved_places();
    match place {
        Some(r) => all.insert(key.to_string(), r),
        None => all.remove(key),
    };
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_string(&all).unwrap_or_default()).is_ok() {
        if let Err(e) = std::fs::rename(&tmp, &path) {
            eprintln!("rooms: places not saved: {e}");
        }
    }
}

/// Leaves the open room for good: the server is told before we go on, and the saved
/// place is forgotten. `wait`: how long to wait for the server to be told (exiting).
pub fn leave_for_good(app: &App, wait: std::time::Duration) {
    // STREAMER_DEBUG_LEAVE_KEEPS_REJOIN: a rejoin goes on after Leave (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_LEAVE_KEEPS_REJOIN").is_none() {
        app.rejoin_cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    // Gone from the app's state at once; torn down on a thread of its own.
    let s = app.session.lock().unwrap().take();
    let key = app.joined.lock().unwrap().take();
    let direct = app.direct.lock().unwrap().take();
    // On purpose: what we did there does not come back (the room open, or being joined again).
    let place = key.clone().or_else(|| app.rejoin_key.lock().unwrap().clone().filter(|_| s.is_none()));
    if let Some(k) = &place {
        come_back::left(app, k);
    }
    if s.is_none() && key.is_none() && direct.is_none() {
        return;
    }
    // The direct connection's pair goes with it.
    if direct.is_some() {
        chats::clear_direct_pair();
        dm_direct::forget_accepted();
    }
    leave_off_thread(key.clone().as_deref(), move || {
        if let Some(s) = s {
            s.leave_and_wait(wait);
        }
        if let Some(k) = key {
            save_place(&k, None);
        }
        // A direct connection ends with the session; the other side sees it close.
        if let Some((c, _)) = direct {
            // A moment for our Leave to reach them before the channel closes.
            if c.is_open() {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            c.close();
        }
    });
}

impl App {
    /// A message for the UI, also written to the log.
    pub fn notify(&self, msg: String) {
        eprintln!("notice: {msg}");
        *self.notice.lock().unwrap() = Some(msg);
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct PeerView {
    pub id: u64,
    pub name: String,
    pub streaming: bool,
    pub me: bool,
    pub watching: bool,
    /// Us only: the others are not shown that we are here (`hidden`).
    pub hidden: bool,
    /// Connected here, with another room open ("in another room").
    pub away: bool,
    /// In a direct connection, this room kept in the background ("in a direct connection").
    pub direct: bool,
    /// The game they play (they share it in this room); ours for us, if shared here.
    pub game: Option<String>,
    /// Away from the computer for this many seconds (`idle`); None: here, or not shown.
    pub idle: Option<u64>,
    /// No connection with them because of their version: surely before 0.5 (true), or they never
    /// said it (false: older still, or the server loses their messages).
    pub outdated: Option<bool>,
    /// No connection with them: nothing direct works, and the relay's traffic is used up.
    pub relay_missed: bool,
    /// Whether our stream can reach them (and theirs us): not over a relay that takes none.
    /// None: no connection with them (yet).
    pub streams: Option<bool>,
    /// Goes by our name and has no connection with us yet: perhaps our phone, coming.
    pub connecting: bool,
    /// In voice, and streaming, for this many seconds; None: not, or not known since when (they
    /// have an older version and were at it before we came).
    pub voice_secs: Option<u64>,
    pub live_secs: Option<u64>,
}

/// Whether a stream started now would reach nobody (`go_live` refuses it).
pub fn nobody_to_stream(s: &Snapshot) -> bool {
    reaches_nobody(s.peers.iter().filter(|p| !p.me).map(|p| p.streams), &s.hidden_waits)
}

/// The ways of a stream that the user is told of: not of `unseen` members, nor of `ours` (our own
/// devices) that it cannot reach.
fn told_ways(ways: impl IntoIterator<Item = (u64, bool)>, ours: &[u64], unseen: &[u64]) -> Vec<Option<bool>> {
    ways.into_iter().filter(|(id, way)| !unseen.contains(id) && (*way || !ours.contains(id))).map(|(_, way)| Some(way)).collect()
}

/// `waits`: who has no link with us only because we are hidden (`hidden::waiting`). A stream shows
/// us, and they may have a direct one.
fn reaches_nobody(ways: impl IntoIterator<Item = Option<bool>>, waits: &[String]) -> bool {
    waits.is_empty() && media::chat::nobody_to_stream(ways)
}

/// Who here would not see our stream: connected over a relay that takes none.
pub fn wont_see(peers: &[PeerView]) -> Vec<&str> {
    peers.iter().filter(|p| !p.me && p.streams == Some(false)).map(|p| p.name.as_str()).collect()
}

/// The game we play now (`games::main_game`), for the bar above our name.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct GameNow {
    /// Its window, to stream it.
    pub hwnd: u64,
    pub name: String,
    /// Its program ("game.exe"), to mark it a game.
    pub exe: String,
    /// May be shown to the others at all: in a game library or marked a game; a guess (a
    /// window over its whole monitor) or one its user hid is not (`games::shown_to_others`).
    pub shown: bool,
    /// Its user hid it from the others.
    pub hidden: bool,
    /// Shown to the others in the open room.
    pub shared: bool,
    /// The settings' switch for all of it (`games::status_on`).
    pub status: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Snapshot {
    pub connected: bool,
    pub room: String,
    /// The room's display name from the server.
    pub title: Option<String>,
    pub me: u64,
    pub peers: Vec<PeerView>,
    pub watches: Vec<sampler::WatchStats>,
    pub live: Option<sampler::LiveStats>,
    pub notice: Option<String>,
    pub link: Option<String>,
    /// A direct session (no server, beta): "connected" or "waiting".
    pub direct: Option<&'static str>,
    pub voice: VoiceView,
    /// The connection to the server broke and is being made again (our place is kept).
    pub reconnecting: bool,
    /// The user's word is missing to go on at another server.
    pub asks: Option<group::Another>,
    /// Room codes of rooms kept connected in the background (watching or streaming there).
    pub background: Vec<String>,
    /// The game we play, if any.
    pub game: Option<GameNow>,
    /// Someone has been in the room's voice for this many seconds; None: nobody, or not known.
    pub voice_secs: Option<u64>,
    /// We are hidden here, and these members' apps know of no hidden ones: the chat with them
    /// waits until we are shown (`hidden`).
    pub hidden_waits: Vec<String>,
}

/// Seconds since `at` (`Session::voice_since` and the like).
fn secs_since(at: media::since::Ms) -> u64 {
    (media::since::now() - at).max(0) as u64 / 1000
}

/// The room's voice chat as the UI shows it.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct VoiceView {
    /// We are in voice.
    pub joined: bool,
    /// Everyone in voice, us included when joined.
    pub members: Vec<u64>,
    /// Those whose sound is above the speaking threshold right now.
    pub speaking: Vec<u64>,
    pub mic_muted: bool,
    pub deafened: bool,
    /// Others in voice with their microphone off / sound off.
    pub muted: Vec<u64>,
    pub deaf: Vec<u64>,
    /// Others in voice whose connection with us is being made / punched through the NAT /
    /// up through a punched hole (when we are in voice; the rest are up the usual way).
    pub connecting: Vec<u64>,
    pub punching: Vec<u64>,
    pub punched: Vec<u64>,
    /// And up over the relay.
    pub relayed: Vec<u64>,
    /// Of those, whom a direct way is looked for to meanwhile.
    pub relay_looks: Vec<u64>,
    /// Push-to-talk is on, and whether its key is down now.
    pub ptt: bool,
    pub talking: bool,
    /// In voice in another room, kept in the background (its room code); `joined` is false.
    pub elsewhere: Option<String>,
}

/// What the voice settings say (the UI keeps them in its settings).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VoiceSettings {
    /// Device ids, None for the system's default.
    pub mic: Option<String>,
    pub speakers: Option<String>,
    /// Push-to-talk key (a Windows virtual-key code), None for voice activity.
    pub ptt_key: Option<i32>,
    /// Sounds for messages; for voice (who joins and leaves, our microphone and sound); for
    /// streams (one starts or ends, someone watches ours); and for push-to-talk.
    pub message_sounds: bool,
    pub voice_sounds: bool,
    pub stream_sounds: bool,
    pub ptt_sounds: bool,
    /// Voice activity threshold, dBFS; None sends all the time (noise suppression only).
    pub threshold: Option<f64>,
    /// Streams' sound through the shared output, for the echo canceller (~20 ms later).
    /// Takes effect for streams watched from then on.
    pub stream_echo: bool,
    /// The microphone's processing: echo cancelling, noise suppression, gain.
    pub dsp: media::voice::DspConfig,
}

impl VoiceSettings {
    /// Whether the sound `c` is on.
    fn plays(&self, c: media::sounds::Cue) -> bool {
        use media::sounds::Cue::*;
        match c {
            Message | RoomMessage => self.message_sounds,
            VoiceJoined | VoiceLeft | MicOff | MicOn => self.voice_sounds,
            LiveStart | LiveEnd | ViewerJoined | ViewerLeft => self.stream_sounds,
            TalkOn | TalkOff => self.ptt_sounds,
        }
    }
}

/// Sound above this (dBFS over 100 ms) counts as speaking.
const SPEAKING_DB: f64 = -50.0;

/// The voice part of the snapshot; cheap, for the fast "who is speaking" refresh.
/// The room whose voice we are in: the open one, or one kept in the background; else the
/// open room. Voice controls act on it.
fn voice_session(app: &App) -> Option<Arc<Session>> {
    let open = app.session.lock().unwrap().clone();
    if open.as_ref().is_some_and(|s| s.voice().is_some()) {
        return open;
    }
    let bg = app.background.lock().unwrap().iter().find(|(_, s)| s.voice().is_some()).map(|(_, s)| s.clone());
    bg.or(open)
}

pub fn voice_view(app: &App) -> VoiceView {
    let (mic_muted, deafened) = *app.voice_prefs.lock().unwrap();
    let ptt = app.voice_settings.lock().unwrap().ptt_key.is_some();
    let s = app.session.lock().unwrap().clone();
    let Some(s) = s else { return VoiceView { mic_muted, deafened, ptt, ..Default::default() } };
    let mut members = s.voice_members();
    let mut speaking = vec![];
    let voice = s.voice();
    let mut talking = false;
    let (mut connecting, mut punching, mut punched, mut relayed) = (vec![], vec![], vec![], vec![]);
    if let Some(v) = &voice {
        let links = v.links();
        for id in members.iter().copied().filter(|id| *id != s.id) {
            use media::voice::Link;
            match links.iter().find(|(p, _)| *p == id).map(|(_, l)| *l) {
                // In voice, but no connection with them yet.
                None | Some(Link::Connecting) => connecting.push(id),
                Some(Link::Punching) => punching.push(id),
                Some(Link::Punched) => punched.push(id),
                Some(Link::Relayed) => relayed.push(id),
                Some(Link::Direct) => {}
            }
        }
        members.push(s.id);
        talking = v.transmitting();
        if talking && v.mic_db() > SPEAKING_DB {
            speaking.push(s.id);
        }
        for (id, db) in v.peer_db() {
            if db > SPEAKING_DB {
                speaking.push(id);
            }
        }
    }
    members.sort_unstable();
    members.dedup();
    speaking.sort_unstable();
    let states = s.voice_states();
    let mut muted: Vec<u64> = states.iter().filter(|(_, st)| st.0 || st.1).map(|(id, _)| *id).collect();
    let mut deaf: Vec<u64> = states.iter().filter(|(_, st)| st.1).map(|(id, _)| *id).collect();
    muted.sort_unstable();
    deaf.sort_unstable();
    let elsewhere = if voice.is_some() { None } else { voice_session(app).filter(|v| v.voice().is_some()).map(|v| v.room.clone()) };
    let talking = talking || voice_session(app).and_then(|v| v.voice()).is_some_and(|v| v.transmitting());
    for l in [&mut connecting, &mut punching, &mut punched, &mut relayed] {
        l.sort_unstable();
    }
    let chat = s.chat();
    let relay_looks = relayed.iter().copied().filter(|id| chat.as_ref().is_some_and(|c| c.relay_looks(*id))).collect();
    VoiceView { joined: voice.is_some(), members, speaking, mic_muted, deafened, muted, deaf, connecting, punching, punched, relayed, relay_looks, ptt, talking, elsewhere }
}

fn cue(app: &App, c: media::sounds::Cue) {
    let on = app.voice_settings.lock().unwrap().plays(c);
    if on {
        media::sounds::play(c);
    }
}

/// Joins the voice chat of the room open now, after what was asked of the voice before. Blocks
/// (it opens the microphone): off the UI thread.
pub fn join_voice(app: &Arc<App>) -> Result<(), String> {
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    // Its turn may come with another room open: this one is kept meanwhile, as while the
    // microphone opens.
    let coming = Joining::new(app, &s);
    let app = app.clone();
    in_queue(queue::Group::Voice, move || {
        let _coming = coming;
        join_voice_now(&app, s)
    })
}

/// A room whose voice the user is joining (`voice_joining`), until dropped. Kept in the
/// background only for this join (switched away from meanwhile), it then closes, if idle: a
/// join that failed leaves it so (nothing if it has its voice, is open, or is saved).
struct Joining(Arc<App>, Arc<Session>);

impl Joining {
    fn new(app: &Arc<App>, s: &Arc<Session>) -> Joining {
        app.voice_joining.lock().unwrap().push(s.clone());
        Joining(app.clone(), s.clone())
    }
}

impl Drop for Joining {
    fn drop(&mut self) {
        {
            let mut j = self.0.voice_joining.lock().unwrap();
            if let Some(i) = j.iter().position(|x| Arc::ptr_eq(x, &self.1)) {
                j.remove(i);
            }
        }
        close_if_idle(&self.0, &self.1);
    }
}

fn join_voice_now(app: &Arc<App>, s: Arc<Session>) -> Result<(), String> {
    if !room_alive(app, &s) {
        eprintln!("voice: {} was left before its voice could be joined", s.room);
        return Ok(());
    }
    // (Hidden, we do not hear whether someone with an older app is in it: `hidden::waiting`.)
    let first = s.voice().is_none() && s.voice_members().is_empty() && hidden::waiting(&s).is_empty();
    // Moved here from another device of ours: the same person goes on (it leaves voice once we
    // are in it, `devices`).
    let ours = chats::our_devices(&s.room);
    let mine = s.voice_members().into_iter().filter(|id| ours.contains(id)).filter_map(|id| s.voice_since(id)).min();
    join_voice_of(app, s.clone(), mine.map(|mine| Began { mine, room: None }))?;
    if first && s.voice().is_some() {
        chats::push_event(&s.room, chat::push::VOICE);
    }
    Ok(())
}

/// `join_voice` in the room of `s`: the open one, or (`come_back`) one in the background.
/// `began`: it was only interrupted, or moved.
fn join_voice_of(app: &Arc<App>, s: Arc<Session>, began: Option<Began>) -> Result<(), String> {
    // Joined by the user: a rejoin still running from a settings change is no longer theirs
    // to finish or undo (it saw "left" and took down the voice joined here).
    let my = {
        let mut r = app.rejoin.lock().unwrap();
        *r = (r.0 + 1, false);
        r.0
    };
    let joining = Joining::new(app, &s);
    join_voice_in(app, s.clone(), began)?;
    drop(joining);
    // The user's last voice action wins, not the join that ended last. `rejoin` holds the
    // number of the latest join (or a settings rejoin) and whether a Leave came after it.
    let (latest_n, left_mark) = *app.rejoin.lock().unwrap();
    let latest = latest_n == my;
    // The room itself was left (or closed) while the microphone opened: nobody holds this
    // voice any more.
    let gone = !room_alive(app, &s);
    let drop_ours = if latest {
        // Left while the microphone opened (`leave_voice` found no voice yet and only marked
        // it): the voice goes again.
        left_mark || gone
    } else {
        // A later join (or its Leave) came while this one opened the microphone: that one
        // decides. Ours goes if that one has its voice already, or was left; if it is still
        // opening, it takes this one down when it ends (below).
        left_mark || gone || voice_elsewhere(app, &s)
    };
    if latest && !drop_ours {
        // One voice at a time: a voice in another room (an earlier join or a settings rejoin
        // that ended first) goes, and its room too if it stayed only for it.
        let open = app.session.lock().unwrap().clone();
        let bg: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, b)| b.clone()).collect();
        for o in open.into_iter().chain(bg).filter(|o| !Arc::ptr_eq(o, &s) && o.voice().is_some()) {
            eprintln!("voice: a voice in {} too; leaving that one", o.room);
            o.leave_voice();
            close_if_idle(app, &o);
        }
    }
    let left = drop_ours;
    if left && s.voice().is_some() {
        eprintln!("voice: left while joining; leaving");
        s.leave_voice();
        close_if_idle(app, &s);
        // As asked: no error for the user.
    }
    Ok(())
}

/// Joins voice in `s`: the open room, or (joining again after a settings change) the room
/// kept in the background whose voice it was.
fn join_voice_in(app: &Arc<App>, s: Arc<Session>, began: Option<Began>) -> Result<(), String> {
    // Voice, like watching and streaming, happens in one room at a time; a room in the
    // background that joins again is that one room.
    let open = app.session.lock().unwrap().as_ref().is_some_and(|o| Arc::ptr_eq(o, &s));
    if open {
        quiet_background(app);
    }
    let (mic, dsp) = {
        let st = app.voice_settings.lock().unwrap();
        (st.mic.clone(), st.dsp.clone())
    };
    let built = rebuild_key(&mic, &dsp);
    let mut cfg = media::voice::VoiceConfig { mic, dsp, ..Default::default() };
    // Tests only: STREAMER_APP_TEST_VOICE=<Hz> sends a tone instead of the microphone and
    // plays nothing.
    if let Some(hz) = std::env::var("STREAMER_APP_TEST_VOICE").ok().and_then(|v| v.parse().ok()) {
        cfg.test_tone = Some(hz);
        // STREAMER_APP_TEST_VOICE_PLAYS: the others still go to the speakers (a silent device
        // chosen in the test's settings), for the output's timing as in use.
        cfg.silent = std::env::var_os("STREAMER_APP_TEST_VOICE_PLAYS").is_none();
    }
    let (mic, deaf) = *app.voice_prefs.lock().unwrap();
    s.set_voice_state(mic || deaf, deaf);
    cfg.mic_off = mic || deaf;
    let transmit = app.voice_settings.lock().unwrap().ptt_key.is_none();
    cfg.transmit = transmit;
    #[cfg(test)]
    voice_room_tests::mic_opens();
    let v = s.join_voice_since(cfg, began).inspect_err(|e| eprintln!("voice failed: {e}"))?;
    *app.voice_built.lock().unwrap() = Some(built);
    // As it is now, not as before the microphone opened (that takes a moment): turned off
    // meanwhile, it was shown as off and went on sending.
    apply_voice_prefs(app, &s);
    let st = app.voice_settings.lock().unwrap().clone();
    // Only if changed meanwhile: the key may be held already (`start_ptt`).
    if st.ptt_key.is_none() != transmit {
        v.set_transmit(st.ptt_key.is_none());
    }
    v.set_threshold(st.threshold.filter(|_| st.ptt_key.is_none()));
    start_ptt(app);
    cue(app, media::sounds::Cue::VoiceJoined);
    eprintln!("voice: joined");
    Ok(())
}

/// What a voice is built from: the microphone and the processing except the denoiser's
/// strength, which the running denoiser takes on the fly (`denoise::set_strength`).
fn rebuild_key(mic: &Option<String>, dsp: &media::voice::DspConfig) -> (Option<String>, media::voice::DspConfig) {
    let mut d = dsp.clone();
    d.deepfilter_strength = 0;
    (mic.clone(), d)
}

/// A room in the background kept only for what it did (its voice, its stream) and not saved:
/// closed keeping its place, as `leave_voice` does. Not while its voice is being joined, or
/// joined again: whoever does that closes it at its end.
fn close_if_idle(app: &App, s: &Arc<Session>) {
    close_if_idle_after(app, s, "its voice went");
}

fn close_if_idle_after(app: &App, s: &Arc<Session>, what: &str) {
    let idle = {
        let rejoining = app.voice_rejoining.lock().unwrap();
        let joining = app.voice_joining.lock().unwrap();
        if s.busy() || rejoining.as_ref().is_some_and(|(_, r)| Arc::ptr_eq(r, s)) || joining.iter().any(|j| Arc::ptr_eq(j, s)) {
            return;
        }
        let mut bg = app.background.lock().unwrap();
        bg.iter().position(|(k, b)| Arc::ptr_eq(b, s) && !is_kept(app, k)).map(|i| bg.remove(i))
    };
    if let Some((k, b)) = idle {
        eprintln!("rooms: {} closed after {what}, place kept", b.room);
        leave_off_thread(Some(&k.clone()), move || b.close_keeping_place());
    }
}

/// The rejoin number `n` of the voice in `s` is over, whichever way: the room no longer counts as
/// busy for it, and one kept in the background only for it closes. Nothing while a newer rejoin
/// of the same room runs: it closed the room under that one, and the voice was lost.
fn rejoin_over(app: &App, n: u64, s: &Arc<Session>) {
    {
        let mut r = app.voice_rejoining.lock().unwrap();
        match &*r {
            Some((m, x)) if Arc::ptr_eq(x, s) && *m != n => return,
            Some((_, x)) if Arc::ptr_eq(x, s) => *r = None,
            _ => {}
        }
    }
    close_if_idle(app, s);
}

/// Whether a session other than `s` (the open one or one in the background) has a voice.
fn voice_elsewhere(app: &App, s: &Arc<Session>) -> bool {
    let open = app.session.lock().unwrap().clone();
    let bg: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, b)| b.clone()).collect();
    open.into_iter().chain(bg).any(|o| !Arc::ptr_eq(&o, s) && o.voice().is_some())
}

/// Whether `s` is still a room of ours: the open one or one kept in the background.
fn room_alive(app: &App, s: &Arc<Session>) -> bool {
    app.session.lock().unwrap().as_ref().is_some_and(|o| Arc::ptr_eq(o, s)) || app.background.lock().unwrap().iter().any(|(_, b)| Arc::ptr_eq(b, s))
}

/// Leaves the voice, after what was asked of it before; the answer comes once it is left.
pub fn leave_voice(app: &Arc<App>) -> Receiver<()> {
    // A join (or a rejoin) still opening the microphone gives up at once; one that waits before
    // this in the queue takes the mark off as it begins, and is left in its turn.
    app.rejoin.lock().unwrap().1 = true;
    let app = app.clone();
    queue::add(queue::Group::Voice, move || leave_voice_now(&app))
}

fn leave_voice_now(app: &App) {
    // Nor must `come_back`: told before (stopping takes a moment) and after the voice went (it
    // notes what runs).
    come_back::voice_left(app);
    struct Left<'a>(&'a App);
    impl Drop for Left<'_> {
        fn drop(&mut self) {
            come_back::voice_left(self.0);
        }
    }
    let _left = Left(app);
    // A rejoin still opening the microphone must not bring the voice back.
    app.rejoin.lock().unwrap().1 = true;
    *app.voice_built.lock().unwrap() = None;
    let s = voice_session(app);
    if let Some(s) = s {
        if s.voice().is_some() {
            s.leave_voice();
            cue(app, media::sounds::Cue::VoiceLeft);
            eprintln!("voice: left");
            // A room kept in the background only for its voice has nothing left to do there:
            // it closes keeping its place, as one switched away from idle does.
            close_if_idle_after(app, &s, "leaving its voice");
        }
    }
}

/// Microphone off or on. Turning it on also brings the sound back (as Discord does).
pub fn set_mic_muted(app: &App, on: bool) {
    {
        let mut p = app.voice_prefs.lock().unwrap();
        p.0 = on;
        if !on {
            p.1 = false;
        }
    }
    voice_prefs_changed(app);
    cue(app, if on { media::sounds::Cue::MicOff } else { media::sounds::Cue::MicOn });
}

/// Sound off (the microphone goes off with it) or on.
pub fn set_deafened(app: &App, on: bool) {
    app.voice_prefs.lock().unwrap().1 = on;
    voice_prefs_changed(app);
    cue(app, if on { media::sounds::Cue::MicOff } else { media::sounds::Cue::MicOn });
}

/// `s` and its voice, if it has one yet, get the microphone and the sound as `voice_prefs` says
/// now. One at a time: of a join and a button at once, the last one applies what is newest.
fn apply_voice_prefs(app: &App, s: &Session) {
    let _one = app.voice_applying.lock().unwrap_or_else(|e| e.into_inner());
    let (mic, deaf) = *app.voice_prefs.lock().unwrap();
    s.set_voice_state(mic || deaf, deaf);
    if let Some(v) = s.voice() {
        v.set_mic_muted(mic || deaf);
        v.set_deafened(deaf);
    }
}

fn voice_prefs_changed(app: &App) {
    if let Some(s) = voice_session(app) {
        apply_voice_prefs(app, &s);
    }
    let (mic, deaf) = *app.voice_prefs.lock().unwrap();
    eprintln!("voice: microphone {}, sound {}", if mic || deaf { "off" } else { "on" }, if deaf { "off" } else { "on" });
}

/// The microphone's level before the threshold (dBFS): in voice, or during the microphone
/// test.
pub fn mic_input_db(app: &App) -> Option<f64> {
    voice_session(app).and_then(|s| s.voice()).map(|v| v.input_db()).or_else(|| app.mic_test.lock().unwrap().as_ref().map(|t| t.level_db()))
}

/// "Hear yourself": the microphone, processed as in voice, to the speakers. Starts it with the
/// settings as they are now (again, if on), or stops it; no answer when asked again before it ran.
/// Tests: STREAMER_APP_TEST_VOICE=<Hz> uses a tone and plays nothing.
pub fn set_mic_test(app: &Arc<App>, on: bool) -> Receiver<Result<(), String>> {
    let app = app.clone();
    queue::latest(queue::Group::Voice, "mic test", move || set_mic_test_now(&app, on))
}

fn set_mic_test_now(app: &App, on: bool) -> Result<(), String> {
    let old = app.mic_test.lock().unwrap().take();
    drop(old);
    if !on {
        return Ok(());
    }
    let (mic, speakers, dsp) = {
        let st = app.voice_settings.lock().unwrap();
        (st.mic.clone(), st.speakers.clone(), st.dsp.clone())
    };
    let tone = std::env::var("STREAMER_APP_TEST_VOICE").ok().and_then(|v| v.parse().ok());
    let silent = tone.is_some();
    let t = media::mictest::MicTest::start(mic, speakers, &dsp, tone, silent)?;
    *app.mic_test.lock().unwrap() = Some(t);
    Ok(())
}

/// Programs playing sound now that a stream of the whole system's sound would take in (not
/// Backseat, not sound routers), by executable name: what the settings offer to exclude.
pub fn sounding_programs() -> Vec<String> {
    // STREAMER_DEBUG_SOUNDING_SLOW_MS=<ms>: the listing takes that much longer (tests).
    if let Some(ms) = std::env::var("STREAMER_DEBUG_SOUNDING_SLOW_MS").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    #[cfg(windows)]
    {
        let mut v: Vec<String> = media::audio_apps::to_capture(&media::audio_apps::audio_apps()).into_iter().map(|a| a.exe).filter(|e| !e.is_empty()).collect();
        v.sort_by_key(|e| e.to_ascii_lowercase());
        v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        v
    }
    #[cfg(not(windows))]
    vec![]
}

pub fn mic_test_on(app: &App) -> bool {
    app.mic_test.lock().unwrap().is_some()
}

/// One member's loudness in voice, 0..2 (1: as they send it).
pub fn set_peer_volume(app: &App, id: u64, v: f64) {
    let voice = voice_session(app).and_then(|s| s.voice());
    if let Some(voice) = voice {
        voice.set_peer_volume(id, v);
    }
}

/// What each member in voice sounds like here now (dBFS over 100 ms, after their volume).
pub fn voice_levels(app: &App) -> Vec<(u64, f64)> {
    voice_session(app).and_then(|s| s.voice()).map(|v| v.peer_db()).unwrap_or_default()
}

pub fn peer_volume(app: &App, id: u64) -> f64 {
    voice_session(app).and_then(|s| s.voice()).map(|v| v.peer_volume(id)).unwrap_or(1.0)
}

/// One member's sound off for us only (their volume kept), or on again.
pub fn set_peer_muted(app: &App, id: u64, on: bool) {
    if let Some(v) = voice_session(app).and_then(|s| s.voice()) {
        eprintln!("voice: {id} {} here", if on { "muted" } else { "unmuted" });
        v.set_peer_muted(id, on);
    }
}

/// Mouth to ear with a member in voice, in parts; None when not in voice with them.
pub fn peer_latency(app: &App, id: u64) -> Option<media::voice::PeerLatency> {
    voice_session(app).and_then(|s| s.voice()).and_then(|v| v.peer_latency(id))
}

/// One person in "My connection": how late their voice reaches us (ms, None before it is
/// known), what of it waits before our mixer (their network held it), and the way.
#[derive(Clone, Debug)]
pub struct LinkPeer {
    pub id: u64,
    pub name: String,
    pub voice_ms: Option<f64>,
    pub held_ms: f64,
    /// "direct", "punched", "relayed", "connecting", "punching".
    pub path: &'static str,
    /// Their voice comes late, and their network keeps holding it back (`steady`).
    pub late: bool,
    pub held: bool,
}

/// "My connection": everyone in voice with us, what we send and get, the server's round trip.
#[derive(Clone, Debug, Default)]
pub struct MyLink {
    pub peers: Vec<LinkPeer>,
    /// Live: what we send now (Mbit/s).
    pub up_mbit: Option<f64>,
    /// What our watches bring (Mbit/s).
    pub down_mbit: f64,
    pub server_ms: Option<u64>,
    /// A watched stream keeps losing packets (`steady`).
    pub losing: bool,
}

impl MyLink {
    /// All is well: nobody's voice is late and no watch losing or standing.
    pub fn good(&self, watches: &[sampler::WatchStats]) -> bool {
        !self.losing && self.peers.iter().all(|p| !p.late) && watches.iter().all(|w| w.stalls_min == 0)
    }
}

/// What the watches bring together. Not `sum`: of none it is -0.0 ("Receiving -0.0 Mbit/s").
fn down_mbit(watches: &[sampler::WatchStats]) -> f64 {
    watches.iter().fold(0.0, |all, w| all + w.mbit)
}

/// Reads "My connection" (short locks: the sessions', the voice's latency table), evened out
/// with the readings before it.
pub fn my_link(app: &App, watches: &[sampler::WatchStats], steady: &mut steady::Steady) -> MyLink {
    let mut l = my_link_now(app, watches);
    steady.settle(&mut l, watches.iter().map(|w| (w.streamer, w.loss_pct)), std::time::Instant::now());
    l
}

fn my_link_now(app: &App, watches: &[sampler::WatchStats]) -> MyLink {
    let mut l = MyLink { down_mbit: down_mbit(watches), ..Default::default() };
    l.up_mbit = app.sampler.live().map(|x| x.upload_mbit);
    l.server_ms = app.session.lock().unwrap().clone().and_then(|s| s.server_rtt_ms());
    let Some(s) = voice_session(app) else { return l };
    let Some(v) = s.voice() else { return l };
    // All from the voice's own session (it may be a room in the background, not the open one).
    let names: std::collections::HashMap<u64, String> = s.peers().into_iter().map(|p| (p.id, p.name)).collect();
    let links = v.links();
    let mut members = s.voice_members();
    members.sort_unstable();
    members.dedup();
    for id in members.into_iter().filter(|id| *id != s.id) {
        use media::voice::Link;
        let lat = v.peer_latency(id);
        let path = match links.iter().find(|(p, _)| *p == id).map(|(_, l)| *l) {
            None | Some(Link::Connecting) => "connecting",
            Some(Link::Punching) => "punching",
            Some(Link::Punched) => "punched",
            Some(Link::Relayed) => "relayed",
            Some(Link::Direct) => "direct",
        };
        l.peers.push(LinkPeer {
            id,
            name: names.get(&id).cloned().unwrap_or_default(),
            voice_ms: lat.filter(|x| x.theirs.is_some() && x.network.is_some()).map(|x| x.total()),
            held_ms: lat.map(|x| x.buffer).unwrap_or(0.0),
            path,
            late: false,
            held: false,
        });
    }
    l
}

pub fn peer_muted(app: &App, id: u64) -> bool {
    voice_session(app).and_then(|s| s.voice()).is_some_and(|v| v.peer_muted(id))
}

/// Microphones (`input`) or speakers to pick from. Listing them takes ~0.7 s each (measured),
/// so the lists are kept: made in the background at start, renewed in the background each
/// time they are asked for; only the very first ask waits.
pub fn audio_devices(input: bool) -> Vec<media::playback::Device> {
    let cached = DEVICES.lock().unwrap().clone();
    match cached {
        Some((i, o)) => {
            refresh_audio_devices();
            if input { i } else { o }
        }
        None => {
            let (i, o) = (media::playback::devices(true), media::playback::devices(false));
            *DEVICES.lock().unwrap() = Some((i.clone(), o.clone()));
            if input { i } else { o }
        }
    }
}

static DEVICES: Mutex<Option<(Vec<media::playback::Device>, Vec<media::playback::Device>)>> = Mutex::new(None);

/// Lists the sound devices again off the calling thread (one listing at a time).
pub fn refresh_audio_devices() {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let both = (media::playback::devices(true), media::playback::devices(false));
        *DEVICES.lock().unwrap() = Some(both);
        BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// Applies the voice settings: speakers at once, a new microphone by rejoining voice,
/// push-to-talk from the next key poll. In the voice's queue; only the latest settings count.
pub fn set_voice_settings(app: &Arc<App>, new: VoiceSettings) -> Receiver<()> {
    let app = app.clone();
    queue::latest(queue::Group::Voice, "settings", move || set_voice_settings_now(&app, new))
}

fn set_voice_settings_now(app: &Arc<App>, new: VoiceSettings) {
    let old = std::mem::replace(&mut *app.voice_settings.lock().unwrap(), new.clone());
    chats::set_sounds(new.message_sounds);
    if old.speakers != new.speakers {
        media::playback::set_device(new.speakers.clone());
    }
    // The denoiser's strength changes in place, in voice and in the microphone test.
    media::denoise::set_strength(new.dsp.deepfilter_strength);
    let rebuild = rebuild_key(&old.mic, &old.dsp) != rebuild_key(&new.mic, &new.dsp);
    // The microphone test hears the settings as they are now.
    if mic_test_on(app) && (rebuild || old.speakers != new.speakers) {
        if let Err(e) = set_mic_test_now(app, true) {
            eprintln!("mic test: {e}");
        }
    }
    let voice = voice_session(app).and_then(|s| s.voice());
    if let Some(v) = &voice {
        if old.ptt_key != new.ptt_key {
            v.set_transmit(new.ptt_key.is_none());
        }
        // The threshold is for voice activity; push-to-talk sends what the key lets through.
        v.set_threshold(new.threshold.filter(|_| new.ptt_key.is_none()));
    }
    if rebuild && voice.is_some() {
        eprintln!("voice: microphone changed, rejoining");
        // The voice joins again where it was, also in a room kept in the background.
        if let Some(s) = voice_session(app) {
            let began = s.voice_began();
            let my = {
                let mut r = app.rejoin.lock().unwrap();
                *r = (r.0 + 1, false);
                r.0
            };
            // Marked before the voice goes: a room switched away from in between was closed.
            *app.voice_rejoining.lock().unwrap() = Some((my, s.clone()));
            s.leave_voice();
            let a = app.clone();
            // Whether this rejoin may go on: not taken over by a newer one, the voice not left
            // meanwhile, its room still ours (a room switched away from while it rejoined is
            // closed).
            let still = move |a: &Arc<App>, s: &Arc<Session>| -> (bool, bool) {
                let (n, left) = *a.rejoin.lock().unwrap();
                let mine = n == my;
                (mine && !left && room_alive(a, s), mine)
            };
            std::thread::spawn(move || {
                // Done (whichever way): the room no longer counts as busy for it.
                // A room kept in the background only for this rejoin and left without a voice
                // closes keeping its place, as leave_voice does: it stayed online for good.
                struct Done(Arc<App>, u64, Arc<Session>);
                impl Drop for Done {
                    fn drop(&mut self) {
                        rejoin_over(&self.0, self.1, &self.2);
                    }
                }
                // After a join that should not have happened: the voice is left when this rejoin
                // still owns it, or when its room is gone (nothing else can reach that microphone).
                let settle = |a: &Arc<App>, s: &Arc<Session>, joined: bool| -> bool {
                    let (ok, mine) = still(a, s);
                    if ok {
                        return false;
                    }
                    // Or a voice was joined in another room meanwhile (one voice at a time).
                    let elsewhere = voice_elsewhere(a, s);
                    // Or the user's last voice action was a Leave (after a later join).
                    let left_after = a.rejoin.lock().unwrap().1;
                    let orphan = !room_alive(a, s) || elsewhere || left_after;
                    if joined && (mine || orphan) {
                        eprintln!("voice: rejoined after leaving or into a closed room, left again");
                        s.leave_voice();
                        if mine {
                            *a.voice_built.lock().unwrap() = None;
                        }
                    }
                    true
                };
                let _done = Done(a.clone(), my, s.clone());
                if !still(&a, &s).0 {
                    eprintln!("voice: rejoin dropped (left, taken over or room closed)");
                    return;
                }
                // Tests only: STREAMER_DEBUG_REJOIN_SLOW=<ms>, a microphone slow to open.
                if let Some(ms) = std::env::var("STREAMER_DEBUG_REJOIN_SLOW").ok().and_then(|v| v.parse().ok()) {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    // Checked again right before joining.
                    if !still(&a, &s).0 {
                        eprintln!("voice: rejoin dropped (left, taken over or room closed)");
                        return;
                    }
                }
                let mut r = join_voice_in(&a, s.clone(), began);
                // Joined after the voice was left or the room closed: the microphone it opened
                // would stay open, out of reach. A newer rejoin owns the voice: leave it be.
                if settle(&a, &s, r.is_ok()) {
                    return;
                }
                // A change made while this joined found no voice to rejoin and was lost: the
                // voice ran with the earlier settings. Join again until it has the current ones.
                for _ in 0..5 {
                    if r.is_err() || s.voice().is_none() || !still(&a, &s).0 {
                        break;
                    }
                    let now = {
                        let st = a.voice_settings.lock().unwrap();
                        rebuild_key(&st.mic, &st.dsp)
                    };
                    if a.voice_built.lock().unwrap().as_ref() == Some(&now) {
                        break;
                    }
                    eprintln!("voice: settings changed while rejoining, again");
                    s.leave_voice();
                    r = join_voice_in(&a, s.clone(), began);
                    if settle(&a, &s, r.is_ok()) {
                        return;
                    }
                }
                if let Err(e) = r {
                    a.notify(format!("error:{e}"));
                }
            });
        }
    }
    start_ptt(app);
}

/// Push-to-talk: polls the key every 10 ms while in voice with a key set (one thread).
fn start_ptt(app: &Arc<App>) {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let weak = Arc::downgrade(app);
    std::thread::Builder::new()
        .name("push-to-talk".into())
        .spawn(move || {
            let mut down = false;
            let mut ticks = 0u32;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(10));
                let Some(app) = weak.upgrade() else { return };
                ticks += 1;
                // Every 10 s in voice (was 2 s: half of a log's lines): how loud the microphone is at each step (numbers only,
                // no sound kept), to tell a quiet device from a closed threshold or mute.
                if ticks % 1000 == 0 {
                    if let Some(v) = voice_session(&app).and_then(|s| s.voice()) {
                        let (raw, processed, sent) = v.level_report();
                        eprintln!("voice levels: device {raw:.0} dB, processed {processed:.0} dB, sent {sent:.0} dB, sending {}", v.transmitting());
                    }
                }
                let key = app.voice_settings.lock().unwrap().ptt_key;
                let voice = voice_session(&app).and_then(|s| s.voice());
                let (Some(key), Some(v)) = (key, voice) else {
                    down = false;
                    continue;
                };
                // Tests only: STREAMER_APP_TEST_PTT holds the key from +6 s to +10 s of the app.
                let now = match test_ptt() {
                    Some(held) => held,
                    None => media::platform::key_down(key),
                };
                if now != down {
                    down = now;
                    v.set_transmit(now);
                    cue(&app, if now { media::sounds::Cue::TalkOn } else { media::sounds::Cue::TalkOff });
                }
            }
        })
        .unwrap();
}

fn test_ptt() -> Option<bool> {
    static T0: std::sync::OnceLock<Option<std::time::Instant>> = std::sync::OnceLock::new();
    let t0 = (*T0.get_or_init(|| std::env::var_os("STREAMER_APP_TEST_PTT").map(|_| std::time::Instant::now())))?;
    let s = t0.elapsed().as_secs_f64();
    Some((6.0..10.0).contains(&s))
}

/// Sounds for what happened in the room: someone went live or stopped, someone started or
/// stopped watching us, someone joined or left voice while we are in it.
#[derive(Default)]
struct Heard {
    live: std::collections::HashSet<u64>,
    voice: Vec<u64>,
    started: bool,
}

fn event_cue(app: &App, room: &str, e: &Event, h: &mut Heard, play: bool) {
    use media::sounds::Cue;
    let cue = |app: &App, c: Cue| {
        if play {
            cue(app, c);
        }
    };
    match e {
        Event::Peers(peers) => {
            let live: std::collections::HashSet<u64> = peers.iter().filter(|p| p.streaming).map(|p| p.id).collect();
            if h.started {
                if live.difference(&h.live).next().is_some() {
                    cue(app, Cue::LiveStart);
                } else if h.live.difference(&live).next().is_some() {
                    cue(app, Cue::LiveEnd);
                }
            }
            stills::live(room, &live);
            h.live = live;
            h.started = true;
        }
        Event::ViewerJoined { .. } => cue(app, Cue::ViewerJoined),
        Event::ViewerLeft { .. } => cue(app, Cue::ViewerLeft),
        Event::VoiceMembers(m) => {
            let joined = app.session.lock().unwrap().as_ref().is_some_and(|s| s.voice().is_some());
            if joined {
                if m.iter().any(|id| !h.voice.contains(id)) {
                    cue(app, Cue::VoiceJoined);
                } else if h.voice.iter().any(|id| !m.contains(id)) {
                    cue(app, Cue::VoiceLeft);
                }
            }
            h.voice = m.clone();
        }
        _ => {}
    }
}

/// The watched streams only (no notices or links taken), for a quick refresh after a click.
pub fn watches(app: &App) -> Vec<sampler::WatchStats> {
    app.sampler.watches()
}

pub fn snapshot(app: &App) -> Snapshot {
    snapshot_with(app, true)
}

/// The snapshot without taking the notice and the link (they stay for the UI): the local API.
pub fn status(app: &App) -> Snapshot {
    snapshot_with(app, false)
}

/// Tells each room whether it is the open one: a room kept in the background with nothing
/// going on there (no voice, no stream) shows us as "in another room". Only changes are sent
/// (`Session::set_away`); run with every snapshot. STREAMER_DEBUG_NO_AWAY: never told (spoiled).
fn mark_away(app: &App) {
    if std::env::var_os("STREAMER_DEBUG_NO_AWAY").is_some() {
        return;
    }
    let open = app.session.lock().unwrap().clone();
    if let Some(s) = &open {
        s.set_away(false);
    }
    // In a direct connection: the rooms in the background say so ("in a direct connection").
    let direct = app.direct.lock().unwrap().is_some();
    if let Some(s) = &open {
        s.set_in_direct(false);
    }
    let bg: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    for s in bg {
        s.set_away(!s.busy());
        s.set_in_direct(direct);
    }
}

/// The game being played (its window, its name, whether the others may see it:
/// `games::shown_to_others`). The windows are listed every 2 s on a thread of their own (the
/// listing opens every window's process: milliseconds to tens of them with a game running,
/// on the thread that draws, 2026-12-06); this reads the last list, classified with the
/// marks now ("This is a game" shows at once). Before the first list: none.
/// STREAMER_DEBUG_GAME_LIST_SYNC: listed here, on the caller's thread, as before (the spoiled
/// variant).
/// The windows last listed by the game-list thread (`current_game`), and when.
static WINDOW_LIST: Mutex<Option<(std::time::Instant, Vec<media::platform::WindowInfo>)>> = Mutex::new(None);

/// `sources`, with the windows from the game-list thread's last list (at most ~2 s old,
/// classified with the marks now) instead of listing them on the caller's thread: the UI's
/// go-live dialog. Listed here only before the first list.
/// STREAMER_DEBUG_SOURCES_SYNC: always listed here, as before (the spoiled variant).
pub fn sources_now() -> Sources {
    // Any age: a list older than 2 s means the listing is slow now, the very case to keep
    // off the caller's thread (the game-list thread is at it).
    let cached = WINDOW_LIST.lock().unwrap().as_ref().map(|(_, w)| w.clone());
    let Some(mut windows) = cached.filter(|_| std::env::var_os("STREAMER_DEBUG_SOURCES_SYNC").is_none()) else {
        return sources();
    };
    let settings = match state_load().remove("settings") {
        Some(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    };
    games::classify(&mut windows, &games::Marks::from_settings(&settings));
    Sources { monitors: monitor_sources(), windows }
}

/// The windows from the game-list thread's last list (`sources_now`), never listed here: none
/// before the first one.
pub fn windows_now() -> Vec<media::platform::WindowInfo> {
    WINDOW_LIST.lock().unwrap().as_ref().map(|(_, w)| w.clone()).unwrap_or_default()
}

/// Keeps the games that started since the last list for the settings (`games::Seen`).
fn remember_games(windows: &[media::platform::WindowInfo]) {
    static RUNNING: Mutex<Vec<String>> = Mutex::new(vec![]);
    let running: Vec<&media::platform::WindowInfo> = windows.iter().filter(|w| w.game && !w.exe.is_empty()).collect();
    let started: Vec<games::Seen> = {
        let mut before = RUNNING.lock().unwrap();
        let started = running.iter().filter(|w| !before.contains(&w.exe)).map(|w| games::Seen::of(w)).collect();
        *before = running.iter().map(|w| w.exe.clone()).collect();
        started
    };
    if !started.is_empty() && games::remember(&games::Seen::load(&state_load()), &started).is_some() {
        state_update(|s| {
            if let Some(list) = games::remember(&games::Seen::load(s), &started) {
                s.insert("games_seen".into(), games::Seen::value(&list));
            }
        });
    }
}

fn current_game(marks: &games::Marks) -> Option<media::platform::WindowInfo> {
    static LIST: &Mutex<Option<(std::time::Instant, Vec<media::platform::WindowInfo>)>> = &WINDOW_LIST;
    static LISTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let list = || {
        // STREAMER_DEBUG_GAME_LIST_SLOW_MS: a slower listing (tests).
        if let Some(ms) = std::env::var("STREAMER_DEBUG_GAME_LIST_SLOW_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        let windows = sources().windows;
        *LIST.lock().unwrap() = Some((std::time::Instant::now(), windows));
    };
    let stale = LIST.lock().unwrap().as_ref().is_none_or(|(at, _)| at.elapsed() >= std::time::Duration::from_secs(2));
    if stale {
        if std::env::var_os("STREAMER_DEBUG_GAME_LIST_SYNC").is_some() {
            list();
        } else if !LISTING.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let spawned = std::thread::Builder::new().name("game-list".into()).spawn(move || {
                list();
                LISTING.store(false, std::sync::atomic::Ordering::SeqCst);
            });
            if spawned.is_err() {
                LISTING.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
    let mut windows = LIST.lock().unwrap().as_ref().map(|(_, w)| w.clone()).unwrap_or_default();
    games::classify(&mut windows, marks);
    remember_games(&windows);
    games::main_game(&windows).cloned()
}

/// Tells each room (the open one and those in the background) the game we play where we
/// share it (`games::shared_in`) and it may be shown (`games::shown_to_others`), else none.
/// Only changes are sent (`Session::set_game`).
fn mark_game(app: &App) -> Option<GameNow> {
    let settings = match state_load().remove("settings") {
        Some(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    };
    let marks = games::Marks::from_settings(&settings);
    let game = current_game(&marks);
    let open = app.session.lock().unwrap().clone();
    let mut all: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    all.extend(open.clone());
    // STREAMER_DEBUG_NO_GAME_SHARE: test spoil, the game is never told to the others.
    let spoil = std::env::var_os("STREAMER_DEBUG_NO_GAME_SHARE").is_some();
    let status = games::status_on(&settings);
    for s in all {
        s.set_game(game.as_ref().filter(|g| !spoil && status && g.shown && games::shared_in(&settings, &s.room)).map(games::name_of));
    }
    game.map(|w| GameNow { hwnd: w.hwnd, name: games::name_of(&w), shown: w.shown, hidden: marks.hidden.contains(&w.exe.to_lowercase()), status, shared: status && w.shown && open.as_ref().is_some_and(|s| games::shared_in(&settings, &s.room)), exe: w.exe })
}

/// Tells every room that we are away from the computer (`idle::now`), unless the settings say
/// not to. Only changes are sent (`Session::set_idle`).
fn mark_idle(app: &App) -> Option<u64> {
    let mut all: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    all.extend(app.session.lock().unwrap().clone());
    let watching = all.iter().any(|s| !s.watching().is_empty());
    let speaking = voice_session(app).and_then(|s| s.voice()).is_some_and(|v| v.transmitting() && v.mic_db() > SPEAKING_DB);
    let idle = idle::now(watching, speaking);
    let shown = match state_load().get("settings") {
        Some(serde_json::Value::Object(m)) => idle::status_on(m),
        _ => true,
    };
    // STREAMER_DEBUG_NO_IDLE: never told (the spoiled variant).
    let idle = idle.filter(|_| shown && std::env::var_os("STREAMER_DEBUG_NO_IDLE").is_none());
    for s in all {
        s.set_idle(idle);
    }
    idle.map(|d| d.as_secs())
}

fn snapshot_with(app: &App, take: bool) -> Snapshot {
    mark_away(app);
    let game = mark_game(app);
    let my_idle = mark_idle(app);
    let s = app.session.lock().unwrap().clone();
    let (notice, link) = if take { (app.notice.lock().unwrap().take(), app.link.lock().unwrap().take()) } else { (None, None) };
    let Some(s) = s else {
        return Snapshot { connected: false, room: String::new(), title: None, me: 0, peers: vec![], watches: vec![], live: None, notice, link, direct: None, voice: voice_view(app), reconnecting: app.rejoining.load(std::sync::atomic::Ordering::SeqCst), asks: app.rejoin_asks.lock().unwrap().clone().filter(|_| app.rejoining.load(std::sync::atomic::Ordering::SeqCst)), background: background_rooms(app), game, voice_secs: None, hidden_waits: vec![] };
    };
    let watching: Vec<u64> = s.watching().iter().map(|w| w.streamer).collect();
    let away = s.away_peers();
    let in_direct = s.direct_peers();
    let games = s.game_peers();
    let idle = s.idle_peers();
    let relay_missed = s.chat().map(|c| c.relay_missed()).unwrap_or_default();
    let ways = s.chat().map(|c| c.stream_ways()).unwrap_or_default();
    let outdated: std::collections::HashMap<u64, bool> = s.chat().map(|c| c.outdated().into_iter().map(|(id, age)| (id, age == media::chat::Age::Old)).collect()).unwrap_or_default();
    let mine = game.as_ref().filter(|g| g.shared).map(|g| g.name.clone());
    // Someone with a PC and a phone here is one person (`devices`).
    let speaking = s.voice_members();
    // Who asked not to be shown is not (`hidden`): nor told of in any other way.
    let members: Vec<protocol::PeerInfo> = s.peers().into_iter().filter(|p| !p.hidden || p.id == s.id).collect();
    let here: Vec<(u64, bool, bool)> = members.iter().map(|p| (p.id, p.id == s.id || p.streaming || speaking.contains(&p.id), !away.contains(&p.id) && !idle.contains_key(&p.id))).collect();
    let (mut keys, linked) = devices::keys(&s);
    keys.extend(chats::my_key().map(|k| (s.id, k)));
    let doubles = devices::doubles(&here, &keys, &linked);
    let at_hand = devices::at_hand(&here.iter().filter(|(id, _, _)| *id != s.id).copied().collect::<Vec<_>>(), &keys);
    let my_name = members.iter().find(|p| p.id == s.id).map(|p| p.name.clone()).unwrap_or_default();
    let connecting = |p: &protocol::PeerInfo| p.id != s.id && devices::may_be_ours(&my_name, p.id, &p.name, &keys, !ways.contains_key(&p.id) && !outdated.contains_key(&p.id));
    let peers = members
        .into_iter()
        .filter(|p| !doubles.contains(&p.id))
        .map(|p| PeerView { hidden: p.hidden, voice_secs: s.voice_since(p.id).map(secs_since), live_secs: s.live_since(p.id).map(secs_since), connecting: connecting(&p), me: p.id == s.id, watching: watching.contains(&p.id), away: away.contains(&p.id) && !at_hand.contains(&p.id), direct: in_direct.contains(&p.id), game: if p.id == s.id { mine.clone() } else { games.get(&p.id).cloned() }, idle: if p.id == s.id { my_idle } else { idle.get(&p.id).filter(|_| !at_hand.contains(&p.id)).map(|d| d.as_secs()) }, outdated: outdated.get(&p.id).copied(), relay_missed: relay_missed.contains(&p.id), streams: ways.get(&p.id).copied(), id: p.id, name: p.name, streaming: p.streaming })
        .collect();
    Snapshot {
        connected: true,
        hidden_waits: hidden::waiting(&s),
        room: s.room.clone(),
        title: s.title.clone(),
        me: s.id,
        peers,
        watches: app.sampler.watches(),
        live: app.sampler.live(),
        notice,
        link,
        reconnecting: s.reconnecting(),
        asks: s.asks(),
        background: background_rooms(app),
        game,
        // "connected", "punching" (no direct way: a hole is being punched, waiting for the
        // other side), "failed" (no hole either) or "waiting".
        direct: s.direct.then(|| app.direct.lock().unwrap().as_ref().map(|(c, _)| c.status()).unwrap_or("waiting")),
        voice: voice_view(app),
        voice_secs: s.room_voice_since().map(secs_since),
    }
}

/// Whether `c` is the direct connection now.
fn is_direct(app: &App, c: &Arc<media::direct::Control>) -> bool {
    app.direct.lock().unwrap().as_ref().is_some_and(|(d, _)| Arc::ptr_eq(d, c))
}

/// A pasted-text direct connection that did not start: forgotten (left in `app.direct`, every
/// later room was refused as "busy" to rejoin and invites from private chats too).
fn drop_direct(app: &App, c: &Arc<media::direct::Control>) {
    let d = {
        let mut d = app.direct.lock().unwrap();
        if d.as_ref().is_some_and(|(d, _)| Arc::ptr_eq(d, c)) { d.take() } else { None }
    };
    let c = d.map_or_else(|| c.clone(), |(c, _)| c);
    std::thread::spawn(move || c.close());
}

/// Makes a session of a direct connection the open one.
fn install_direct(app: &Arc<App>, control: Arc<media::direct::Control>, name: &str, other: &str, inviter: bool) -> Result<(), String> {
    let c = control.clone();
    let (s, events) = Session::direct(control, name, other, inviter)?;
    {
        let mut open = app.session.lock().unwrap();
        // Another room was opened (or this was left) while the texts were made: that stays. The
        // direct session took its place, and the room went on unseen.
        if open.is_some() || !is_direct(app, &c) {
            drop(open);
            std::thread::spawn(move || s.leave());
            return Err(dm_direct::LEFT.into());
        }
        *open = Some(s.clone());
    }
    chats::attach(&s, name);
    let (mine, room) = (Arc::downgrade(&s), s.room.clone());
    app.sampler.attach(s);
    let a = app.clone();
    std::thread::spawn(move || {
        let mut heard = Heard::default();
        while let Ok(e) = events.recv() {
            event_cue(&a, &room, &e, &mut heard, true);
            match e {
                Event::WatchEnded { reason, .. } if !own_end(&reason) => a.notify(format!("watch_ended:{reason}")),
                Event::LiveEnded { .. } => a.notify("live_ended".into()),
                Event::RelayLevel(l) => a.notify(format!("relay_level:{}", relay_level(l))),
                Event::Error(m) => a.notify(format!("error:{m}")),
                // Left on purpose (another room opened): no news, and not ours to close.
                Event::Lost if !is_open_session(&a, &mine) => break,
                Event::Lost => {
                    // The other person left or the connection broke: stop cleanly.
                    // Never connected: no direct way, and no hole through the NATs either. (Why
                    // it did not go on may be said already, with their name.)
                    if !dm_direct::told(&c) {
                        a.notify(if c.punch_failed() && !c.was_open() { "direct_punch_failed" } else { "direct_ended" }.into());
                    }
                    leave_for_good(&a, std::time::Duration::from_millis(100));
                    direct_come_back(&a);
                    break;
                }
                _ => {}
            }
        }
    });
    Ok(())
}

/// The server of room `room` (its code), as saved, open or kept in the background; the built-in
/// one when the build has it.
pub(crate) fn server_of_room(room: &str) -> Option<String> {
    if let Some(b) = built_in() {
        return Some(b.into());
    }
    let app = dm_direct::app()?;
    let saved = app.kept.lock().unwrap().iter().find(|k| k.room == room).map(|k| k.server.clone());
    if saved.is_some() {
        return saved;
    }
    // A place's key is "server|room|name".
    let from_key = |k: &str| {
        let mut p = k.split('|');
        let s = p.next()?;
        (p.next()? == room).then(|| s.to_string())
    };
    let open = app.joined.lock().unwrap().as_deref().and_then(from_key);
    if open.is_some() {
        return open;
    }
    let bg = app.background.lock().unwrap().iter().find_map(|(k, _)| from_key(k));
    bg
}
/// A direct connection from a private chat (`dm_direct`) starts: the open room steps into the
/// background (kept connected, unlike the pasted-text way, which leaves it) and opens again
/// when the connection ends. A direct connection before ends.
pub(crate) fn go_direct(app: &Arc<App>, control: Arc<media::direct::Control>, name: &str, other: &str, inviter: bool) -> Result<(), String> {
    // One at a time, and never over one running (an accept and an answer to our invite could
    // both get here: the second tore the first down and lost the room, review round 2).
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if app.direct.lock().unwrap().is_some() {
        std::thread::spawn(move || control.close());
        return Err(dm_direct::ALREADY.into());
    }
    // STREAMER_DEBUG_DIRECT_LEAVES_ROOM: the room is left, as the pasted-text way does (the
    // spoiled variant).
    let back = if std::env::var_os("STREAMER_DEBUG_DIRECT_LEAVES_ROOM").is_some() {
        leave_for_good(app, std::time::Duration::from_millis(300));
        None
    } else {
        let back = app.joined.lock().unwrap().clone();
        step_away(app);
        back
    };
    *app.direct_return.lock().unwrap() = back;
    *app.direct.lock().unwrap() = Some((control.clone(), name.to_string()));
    // STREAMER_DEBUG_DIRECT_SLOW_INSTALL=<ms>: the session is made that much later (tests: a
    // "cancel" then comes before it exists).
    if let Some(ms) = std::env::var("STREAMER_DEBUG_DIRECT_SLOW_INSTALL").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    // STREAMER_DEBUG_DIRECT_INSTALL_FAILS: the session is not made (tests of this path).
    let made = if std::env::var_os("STREAMER_DEBUG_DIRECT_INSTALL_FAILS").is_some() { Err("test: no session".to_string()) } else { install_direct(app, control.clone(), name, other, inviter) };
    // STREAMER_DEBUG_DIRECT_FAIL_KEEPS: nothing cleaned up, as at first (the spoiled variant).
    if let (Err(e), true) = (&made, std::env::var_os("STREAMER_DEBUG_DIRECT_FAIL_KEEPS").is_some()) {
        return Err(e.clone());
    }
    if let Err(e) = made {
        // Not connected after all: nothing left half made (every later invite was refused as
        // "busy", review 2026-12-07); the room before it opens again.
        if let Some((c, _)) = app.direct.lock().unwrap().take() {
            std::thread::spawn(move || c.close());
        }
        dm_direct::forget(&control);
        direct_come_back(app);
        return Err(e);
    }
    Ok(())
}

/// The direct connection from a private chat ended (either side): the room open before it
/// opens again, as it is in the background. Not when another room was opened meanwhile.
fn direct_come_back(app: &App) {
    let Some(key) = app.direct_return.lock().unwrap().take() else { return };
    if app.session.lock().unwrap().is_some() {
        return;
    }
    // The key is "server|room|name".
    let room = key.split('|').nth(1).unwrap_or_default().to_string();
    match open_kept(app, &key, std::time::Instant::now(), &room) {
        Some(_) => eprintln!("direct: back to {room}"),
        None => eprintln!("direct: {room} is not kept any more; not opened again"),
    }
}

/// Direct connection (beta), the inviting side: our invite text. Blocks up to ~8 s.
pub fn direct_invite(app: &Arc<App>, name: &str) -> Result<String, String> {
    leave_for_good(app, std::time::Duration::from_millis(300));
    let control = media::direct::Control::new(&IceConfig::default())?;
    *app.direct.lock().unwrap() = Some((control.clone(), name.to_string()));
    control.invite(name, std::time::Duration::from_secs(8)).inspect_err(|_| drop_direct(app, &control))
}

/// Direct connection, the inviting side: the friend's answer. Connects in a moment.
pub fn direct_accept(app: &Arc<App>, text: &str) -> Result<(), String> {
    let (control, name) = app.direct.lock().unwrap().clone().ok_or("make an invite first")?;
    let other = control.accept(text)?;
    install_direct(app, control.clone(), &name, &other, true).inspect_err(|_| drop_direct(app, &control))
}

/// Direct connection, the invited side: takes the invite, returns our answer text.
/// Blocks up to ~8 s.
pub fn direct_answer(app: &Arc<App>, text: &str, name: &str) -> Result<String, String> {
    leave_for_good(app, std::time::Duration::from_millis(300));
    let control = media::direct::Control::new(&IceConfig::default())?;
    *app.direct.lock().unwrap() = Some((control.clone(), name.to_string()));
    let made = control.answer(text, name, std::time::Duration::from_secs(8)).and_then(|(answer, other)| install_direct(app, control.clone(), name, &other, false).map(|_| answer));
    made.inspect_err(|_| drop_direct(app, &control))
}

const BUILT_IN_SERVER: Option<&str> = option_env!("STREAMER_SERVER_URL");

/// The signaling server fixed at build time (STREAMER_SERVER_URL when compiling), if any.
/// Such a build has no server field and ignores any other address.
pub fn built_in() -> Option<&'static str> {
    BUILT_IN_SERVER.filter(|s| !s.is_empty())
}

/// The servers that work as one (`media::group`), kept over starts of the app; ours may always
/// send people to one another.
fn keep_groups() {
    let known = state_load().get("groups").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
    group::keep(known, |k| {
        let k = serde_json::to_value(k).expect("serializable");
        state_update(|state| {
            state.insert("groups".into(), k);
        });
    });
    if let Some(ours) = built_in() {
        group::trust(ours);
    }
}

/// Test runs (STREAMER_APP_* variables) never look for updates, unless STREAMER_UPDATE_URL
/// points them at a test release.
pub fn updates_enabled() -> bool {
    let on = std::env::var_os("STREAMER_UPDATE_URL").is_some() || !testing();
    eprintln!("update: checks {}", if on { "on" } else { "off" });
    on
}

/// Short codes for direct connection texts: a service keeps a text 5 minutes under an
/// 8-character code (local-drop's /api/backseat/code). Optional: on any failure the app
/// keeps showing the full text, and a pasted full text never needs the service.
#[derive(Serialize, Clone, Debug)]
pub struct ShortCode {
    pub code: String,
    pub expires_in: u64,
}

/// The short-code service; `STREAMER_SHORTCODE_URL` points tests elsewhere.
fn shortcode_service() -> String {
    std::env::var("STREAMER_SHORTCODE_URL").unwrap_or_else(|_| "https://local-drop.onrender.com".into()).trim_end_matches('/').to_string()
}

fn shortcode_agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(secs))).http_status_as_error(false).build().into()
}

/// Puts a direct connection text on the service; gives up after 4 s. Blocks.
pub fn shortcode_put(text: &str) -> Result<ShortCode, String> {
    let url = format!("{}/api/backseat/code", shortcode_service());
    let r = (|| {
        let mut r = shortcode_agent(4).post(&url).header("Content-Type", "application/json").send(serde_json::json!({ "text": text }).to_string()).map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        let body: serde_json::Value = serde_json::from_str(&r.body_mut().read_to_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        if status != 201 {
            return Err(body["error"].as_str().unwrap_or("error").to_string());
        }
        Ok(ShortCode { code: body["code"].as_str().unwrap_or_default().to_string(), expires_in: body["expires_in"].as_u64().unwrap_or(300) })
    })();
    r.inspect_err(|e| eprintln!("shortcode: put failed: {e}"))
}

/// The text behind a short code; gives up after 8 s. "not_found" for an unknown code. Blocks.
pub fn shortcode_get(code: &str) -> Result<String, String> {
    let code: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let url = format!("{}/api/backseat/code/{code}", shortcode_service());
    let r = (|| {
        let mut r = shortcode_agent(8).get(&url).call().map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        let body: serde_json::Value = serde_json::from_str(&r.body_mut().read_to_string().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        match status {
            200 => Ok(body["text"].as_str().unwrap_or_default().to_string()),
            404 => Err("not_found".into()),
            _ => Err(body["error"].as_str().unwrap_or("error").to_string()),
        }
    })();
    r.inspect_err(|e| eprintln!("shortcode: get failed: {e}"))
}

/// Changes the state: what `state_load` gives has the change at once, the file gets it from the
/// settings queue (`state_written` waits for that). As one step: the UI and the rooms' threads
/// both change it, and read and changed apart, the later one dropped the other's change.
pub fn state_update(f: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>)) {
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut map = state_load();
    f(&mut map);
    let Some(path) = paths::state() else { return };
    {
        let mut cache = STATE_CACHE.lock().unwrap();
        // There but not read (`state_read`): what it holds is not ours to write over.
        let lost = cache.as_ref().filter(|c| c.path == path).and_then(|c| c.lost.clone());
        let ours = lost != Some(StateLost::NotSaved);
        *cache = Some(StateCache { path: path.clone(), map: map.clone(), lost });
        if !ours {
            return;
        }
    }
    // Asked while it is our turn, so the last one asked has every change. A slider changes a
    // setting many times a second: only the latest state is written.
    queue::latest(queue::Group::Settings, "state", move || {
        if let Err(e) = state_write(&path, &map) {
            eprintln!("state: save failed: {e}");
        }
    });
}

/// Waits (at most 3 s) until every change of the state is in its file: before the app ends.
pub fn state_written() {
    if queue::settle(queue::Group::Settings, std::time::Duration::from_secs(3)).is_err() {
        eprintln!("state: the last changes are not in the file yet");
    }
}

/// Writes the state file whole: a temporary file first, then a rename over the old one. On the
/// disk before the rename: with the power gone in between, the new name had an empty file.
fn state_write(path: &std::path::Path, map: &serde_json::Map<String, serde_json::Value>) -> std::io::Result<()> {
    use std::io::Write;
    chat::ui_thread::disk("writing the settings");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = std::fs::File::create(&tmp)?;
    file.write_all(&serde_json::to_vec(map)?)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

/// The state file's object, or an empty one when there is none or it cannot be read (then the
/// file is left as it is, or a copy of it is: `state_read`).
/// STREAMER_APP_STATE_FILE reads another file (tests of the GPUI UI).
pub fn state_load() -> serde_json::Map<String, serde_json::Value> {
    let path = std::env::var_os("STREAMER_APP_STATE_FILE").map(std::path::PathBuf::from).or_else(paths::state);
    // Read from the disk once, then kept (saving updates it): the window read and parsed the whole
    // file several times a second (review 2026-12-01).
    // Held over the read: of two threads at once, the later put an older state over a saved one.
    let mut cache = STATE_CACHE.lock().unwrap();
    if let Some(c) = cache.as_ref() {
        if Some(&c.path) == path.as_ref() {
            return c.map.clone();
        }
    }
    let Some(path) = path else { return Default::default() };
    let (map, lost) = state_read(&path);
    *cache = Some(StateCache { path, map: map.clone(), lost });
    map
}

/// The state file was there at the start and gave nothing: the app has no settings and rooms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateLost {
    /// Damaged: a copy of it is kept under this name beside the new one.
    Aside(String),
    /// It does not read, or no copy of the damaged one could be made: it is left as it is and not
    /// written this run, changes hold until the app quits.
    NotSaved,
}

/// What happened to the state file at the start, for the person to know; None: nothing.
pub fn state_lost() -> Option<StateLost> {
    state_load();
    STATE_CACHE.lock().unwrap().as_ref().and_then(|c| c.lost.clone())
}

/// The state, as `state_load` last read or `state_update` changed it, with its file.
struct StateCache {
    path: std::path::PathBuf,
    map: serde_json::Map<String, serde_json::Value>,
    lost: Option<StateLost>,
}

static STATE_CACHE: Mutex<Option<StateCache>> = Mutex::new(None);

/// Reads the state file; with it, why it gave nothing though it is there: it does not read
/// (another program holds it), or it is damaged.
fn state_read(path: &std::path::Path) -> (serde_json::Map<String, serde_json::Value>, Option<StateLost>) {
    use std::io::ErrorKind::NotFound;
    chat::ui_thread::disk("reading the settings");
    let mut read = std::fs::read(path);
    // A few tries: an antivirus may hold it a moment at the start.
    for _ in 0..3 {
        if !matches!(&read, Err(e) if e.kind() != NotFound) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        read = std::fs::read(path);
    }
    let bytes = match read {
        Ok(b) => b,
        Err(e) if e.kind() == NotFound => return Default::default(),
        Err(e) => {
            eprintln!("state: the file does not read ({e}); kept as it is, changes hold until the app quits");
            return (Default::default(), Some(StateLost::NotSaved));
        }
    };
    let why = match serde_json::from_slice(&bytes) {
        Ok(serde_json::Value::Object(m)) => return (m, None),
        Ok(_) => "not an object".to_string(),
        Err(e) => e.to_string(),
    };
    // An earlier copy may be the one with the rooms: another file goes beside it, the same is kept once.
    let aside = (1..)
        .map(|n| path.with_extension(if n == 1 { "json.damaged".into() } else { format!("json.damaged{n}") }))
        .find(|p| !p.exists() || std::fs::read(p).is_ok_and(|b| b == bytes))
        .expect("endless");
    match std::fs::copy(path, &aside) {
        Ok(_) => {
            let name = aside.file_name().unwrap_or_default().to_string_lossy().to_string();
            eprintln!("state: the file is damaged ({why}); a copy is kept as {name}, starting empty");
            (Default::default(), Some(StateLost::Aside(name)))
        }
        Err(e) => {
            eprintln!("state: the file is damaged ({why}) and no copy could be made ({e}); kept as it is, changes hold until the app quits");
            (Default::default(), Some(StateLost::NotSaved))
        }
    }
}

/// Opens the log folder in Explorer, for sending logs with a bug report.
pub fn open_logs() -> Result<(), String> {
    chat::ui_thread::disk("the log folder");
    let dir = media::paths::logs();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::process::Command::new("explorer").arg(&dir).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

pub fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Whether to take betas too (the settings' "betas").
pub fn update_betas() -> bool {
    state_load().get("settings").and_then(|s| s.get("betas")).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// The latest release (with betas when the settings say so) and whether it is newer than
/// this app. Blocks.
pub fn check_update(app: &App) -> Result<update::Release, String> {
    let betas = update_betas();
    let r = update::check(betas);
    match &r {
        Ok(r) => eprintln!("update: this {} latest {} newer {}{}", r.current, r.latest, r.newer, if betas { " (betas on)" } else { "" }),
        Err(e) => eprintln!("update: check failed: {e}"),
    }
    let r = r?;
    *app.release.lock().unwrap() = Some(r.clone());
    Ok(r)
}

/// Downloads the release found by `check_update`, checks it and starts the installer.
/// Returns true when the app must quit now so the installer can replace its files. Blocks.
pub fn install_update(app: &App) -> Result<bool, String> {
    // One at a time (the start's own, the bar's button and the settings' one): a second wrote
    // the same file while the first ran it. Kept once the installer runs: we quit then.
    static ONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if ONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Err("an update is being installed already".into());
    }
    let r = install_update_one(app);
    if !matches!(r, Ok(true)) {
        ONE.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    r
}

fn install_update_one(app: &App) -> Result<bool, String> {
    let r = app.release.lock().unwrap().clone().filter(|r| r.newer).ok_or("no newer release")?;
    let path = update::download(&r).inspect_err(|e| eprintln!("update: {e}"))?;
    eprintln!("update: downloaded and checked {}", path.display());
    update::run_installer(&path)?;
    if std::env::var_os("STREAMER_UPDATE_DRY").is_none() {
        come_back::updating(app);
        leave_everything(app, std::time::Duration::from_millis(500));
        return Ok(true);
    }
    Ok(false)
}

/// The tray menu's words in the UI language.
pub fn tray_text() -> (&'static str, &'static str) {
    match sampler::UI_LANG.lock().unwrap().as_str() {
        "uk" => ("Відкрити Backseat", "Вийти"),
        "ru" => ("Открыть Backseat", "Выйти"),
        _ => ("Open Backseat", "Quit"),
    }
}

/// Codecs this machine can stream (hardware encoders only), e.g. ["h265", "h264", "av1"].
/// STREAMER_DEBUG_CODECS_LATE=SECS (tests): known only that long after being asked for, as on a
/// machine whose encoders take long to try.
pub fn codecs() -> Vec<String> {
    if let Some(s) = std::env::var("STREAMER_DEBUG_CODECS_LATE").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_secs(s));
    }
    // A driver stuck in one encoder's try holds no start back for good.
    media::platform::encodable_codecs_within(std::time::Duration::from_secs(8)).into_iter().map(|c| c.short().to_string()).collect()
}

/// Joins a room (leaving any other). A build with a fixed server goes there. Blocks: run it
/// off the UI thread (creating a video window inside the main window waits for that thread).
pub fn connect(app: &Arc<App>, server: &str, room: &str, name: &str, title: Option<&str>) -> Result<(), String> {
    let server = built_in().unwrap_or(server);
    do_connect(app, server, room, name, title).inspect_err(|e| eprintln!("connect failed: {e}"))
}

/// A join refused because this room's server is still being tried in the background.
pub const BUSY: &str = "busy: this room's server is not answering yet";

/// One join at a time (the open room's, a rejoin's, the background ones'): an invite link
/// arriving twice joined twice and left both connections alive.
static JOINING: Mutex<()> = Mutex::new(());

/// Rooms being left on a thread of their own, by "server|room" (a place's key without the
/// name): a join of the same room waits until our Leave has reached the server and the old
/// links are down, as it did when leaving ran on the UI thread. Never the UI waits for it.
static LEAVING: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LEFT: std::sync::Condvar = std::sync::Condvar::new();

fn room_of(key: &str) -> &str {
    key.rsplit_once('|').map_or(key, |(r, _)| r)
}

/// Runs a room's teardown (`f`: watches, our stream, voice and chat links down, the server
/// told) off the calling thread, the UI's mostly: each of those waits on pipelines (seconds
/// when a link hangs). `key`: the room's place, marked as being left meanwhile.
/// STREAMER_DEBUG_LEAVE_SYNC: on the calling thread, as before (the spoiled variant).
/// STREAMER_DEBUG_LEAVE_SLOW_MS=<ms>: the teardown takes that much longer (tests).
fn leave_off_thread(key: Option<&str>, f: impl FnOnce() + Send + 'static) {
    // Keyless (a direct connection): "", which no join waits for, but quitting does.
    let room = key.map_or(String::new(), |k| room_of(k).to_string());
    LEAVING.lock().unwrap().push(room.clone());
    // Off the list however the teardown ends (a panic in it too: else every join of the
    // room would wait 10 s).
    struct Done(String);
    impl Drop for Done {
        fn drop(&mut self) {
            let mut l = LEAVING.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = l.iter().position(|x| *x == self.0) {
                l.remove(i);
            }
            LEFT.notify_all();
        }
    }
    let done = Done(room);
    let run = move || {
        let _done = done;
        if let Some(ms) = std::env::var("STREAMER_DEBUG_LEAVE_SLOW_MS").ok().and_then(|v| v.parse().ok()) {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        f();
    };
    if std::env::var_os("STREAMER_DEBUG_LEAVE_SYNC").is_some() {
        run();
        return;
    }
    // Handed over once the thread runs: with no thread, here.
    type Job = Box<dyn FnOnce() + Send>;
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    match std::thread::Builder::new().name("room-leave".into()).spawn(move || {
        if let Ok(f) = rx.recv() {
            f();
        }
    }) {
        Ok(_) => {
            let _ = tx.send(Box::new(run));
        }
        Err(e) => {
            eprintln!("rooms: no thread to leave on ({e}); here");
            run();
        }
    }
}

/// Waits (at most 10 s) while the room of place `key` is being left.
fn wait_left(key: &str) {
    let room = room_of(key);
    if room.is_empty() {
        return;
    }
    let t = std::time::Instant::now();
    let mut l = LEAVING.lock().unwrap();
    while l.iter().any(|x| x == room) {
        let rest = std::time::Duration::from_secs(10).saturating_sub(t.elapsed());
        if rest.is_zero() {
            eprintln!("rooms: still leaving {room} after 10 s; joining anyway");
            return;
        }
        l = LEFT.wait_timeout(l, rest).unwrap().0;
    }
    if t.elapsed() > std::time::Duration::from_millis(5) {
        eprintln!("rooms: waited {} ms for {room} to be left", t.elapsed().as_millis());
    }
}

/// Waits (at most `limit`) until no room is being left: quitting.
fn wait_all_left(limit: std::time::Duration) {
    let t = std::time::Instant::now();
    let mut l = LEAVING.lock().unwrap();
    while !l.is_empty() {
        let rest = limit.saturating_sub(t.elapsed());
        if rest.is_zero() {
            return;
        }
        l = LEFT.wait_timeout(l, rest).unwrap().0;
    }
}

/// The answer when the actions before one did not end in time: it does not go ahead.
pub const QUEUE_BUSY: &str = "busy: the last action is still running; try again in a moment";

/// Runs `f` in the queue of `group` and waits for its answer. One stuck there before it holds
/// it up at most 10 s, then it does not run (a join asked long ago would only surprise). Blocks.
fn in_queue<R: Send + 'static>(group: queue::Group, f: impl FnOnce() -> Result<R, String> + Send + 'static) -> Result<R, String> {
    queue::wait(group, std::time::Duration::from_secs(10), f).unwrap_or_else(|e| {
        Err(match e {
            queue::Refused::Busy => QUEUE_BUSY.into(),
            queue::Refused::Broke | queue::Refused::Inside => "internal error".into(),
        })
    })
}

/// `title` names the room if it is new (a room made here, with its invite code as `room`).
fn do_connect(app: &Arc<App>, server: &str, room: &str, name: &str, title: Option<&str>) -> Result<(), String> {
    do_connect_unless(app, server, room, name, title, None)
}

/// `do_connect`; `cancel` set while joining (a rejoin, left meanwhile): the new place is left
/// at once instead of becoming the open room.
fn do_connect_unless(app: &Arc<App>, server: &str, room: &str, name: &str, title: Option<&str>, cancel: Option<&std::sync::atomic::AtomicBool>) -> Result<(), String> {
    // From the click: waiting for another join counts too.
    let t_join = std::time::Instant::now();
    let key = resume_key(server, room, name);
    // This place's background join, if one runs, ends first (then the room comes from the
    // background below); none starts while this one runs. Before the one-join lock: other
    // rooms open meanwhile.
    while !take_join(app, &key) {
        if t_join.elapsed() > std::time::Duration::from_secs(30) {
            return Err(BUSY.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _turn = JoinTurn(app, key.clone());
    // Our Leave of this room (just now, on its own thread) reaches the server first; waited
    // for before the one-join lock, so opening another room meanwhile does not wait on it.
    wait_left(&key);
    // A room kept in the background opens again as it is, with no join: before the one-join
    // lock, which a rejoin against a dead server holds up to 15 s at a time. Only while no other
    // open by the user runs: the later click wins, as before.
    static USER_JOINS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct UserJoin(bool);
    impl Drop for UserJoin {
        fn drop(&mut self) {
            if self.0 {
                USER_JOINS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }
    let _user = UserJoin(cancel.is_none());
    let others = if cancel.is_none() { USER_JOINS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) } else { 0 };
    let early = others == 0;
    if early && cancel.is_none() && app.background.lock().unwrap().iter().any(|(k, _)| *k == key) {
        // A rejoin running holds the lock: it gives up (it sees this flag under the open
        // room's lock before it installs its room) and its room goes back to the background.
        if app.rejoining.load(std::sync::atomic::Ordering::SeqCst) {
            app.rejoin_cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(r) = open_kept(app, &key, t_join, room) {
            return r;
        }
    }
    // One join at a time. Connect runs off the main thread, so an invite link arriving twice
    // (the page opens the app, and the user also presses its button) joined twice and left
    // both connections alive: the same person twice in the room.
    let _one = JOINING.lock().unwrap_or_else(|e| e.into_inner());
    // A rejoin that waited here while another room was opened (or after a Leave) has nothing
    // to do: it would push that room aside.
    let given_up = || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst));
    // Each lock alone (a `||` or `&&` keeps the first operand's guard while it takes the
    // second: two places taking them in the other order could wait on each other for ever).
    let busy = || {
        let open = app.session.lock().unwrap().is_some();
        let joined = app.joined.lock().unwrap().is_some();
        let direct = app.direct.lock().unwrap().is_some();
        open || joined || direct
    };
    if cancel.is_some() && (given_up() || busy()) {
        return Err("left meanwhile".into());
    }
    // Opened by the user again: no longer left (not a rejoin: a Leave during it stands).
    if cancel.is_none() {
        set_left(app, &key, false);
    }
    if let Some(r) = open_kept(app, &key, t_join, room) {
        return r;
    }
    let (s, events) = Session::join_resuming(server, room, name, title, saved_places().remove(&key), hidden::wanted(room))?;
    eprintln!("rooms: joined {room} in {} ms", t_join.elapsed().as_millis());
    chats::attach(&s, name);
    // Tests only: STREAMER_DEBUG_REJOIN_SLOW_JOIN=ms makes a rejoin's join take that much
    // longer, so a Leave can land while it runs.
    if let (Some(_), Some(ms)) = (cancel, std::env::var("STREAMER_DEBUG_REJOIN_SLOW_JOIN").ok().and_then(|v| v.parse().ok())) {
        eprintln!("rooms: (test) the rejoin's join takes {ms} ms more");
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    // A rejoin has nothing to step away from: anything open now (another room, a direct
    // connection) came meanwhile and stays.
    if given_up() || (cancel.is_some() && busy()) {
        s.leave();
        return Err("left meanwhile".into());
    }
    // Joined: only now the open room steps away (into the background, or closed).
    step_away(app);
    save_place(&key, s.resume());
    // Checked again under the open room's lock: a Leave sets the flag before it takes that
    // lock, so it either is seen here or finds this room installed and leaves it.
    let other = {
        let mut open = app.session.lock().unwrap();
        if given_up() || (cancel.is_some() && open.is_some()) {
            drop(open);
            s.leave();
            save_place(&key, None);
            return Err("left meanwhile".into());
        }
        *app.joined.lock().unwrap() = Some(key);
        // Whatever got in meanwhile leaves.
        open.replace(s.clone())
    };
    if let Some(other) = other {
        other.leave();
    }
    app.sampler.attach(s.clone());
    watch_events(app, &s, events, room.to_string());
    Ok(())
}

/// The room of place `key` if it is open already, or kept in the background (then it opens
/// again as it is: no new join). None: it has to be joined.
fn open_kept(app: &App, key: &str, t_join: std::time::Instant, room: &str) -> Option<Result<(), String>> {
    let same = app.joined.lock().unwrap().as_deref() == Some(key);
    if same && app.session.lock().unwrap().is_some() {
        return Some(Ok(()));
    }
    if !app.background.lock().unwrap().iter().any(|(k, _)| *k == key) {
        return None;
    }
    set_left(app, key, false);
    step_away(app);
    // Out of the background and installed in one step under the open room's lock (as
    // `step_away` moves one the other way): never in neither, where a voice joining there
    // would take it for gone. Taken meanwhile (it lost its connection): a join then.
    let kept = {
        let mut open = app.session.lock().unwrap();
        let kept = {
            let mut bg = app.background.lock().unwrap();
            bg.iter().position(|(k, _)| *k == key).map(|i| bg.remove(i).1)
        }?;
        *app.joined.lock().unwrap() = Some(key.to_string());
        *open = Some(kept.clone());
        kept
    };
    eprintln!("rooms: back to {room} (kept in the background), {} ms", t_join.elapsed().as_millis());
    set_videos_hidden(&kept, false);
    app.sampler.attach(kept);
    Some(Ok(()))
}

/// What a room's session tells, handled on a thread of its own (cues, news, a lost place).
fn watch_events(app: &Arc<App>, s: &Arc<Session>, events: std::sync::mpsc::Receiver<Event>, room: String) {
    let a = app.clone();
    let mine = Arc::downgrade(s);
    std::thread::spawn(move || {
        let mut heard = Heard::default();
        // A temporary room ended: that is the news, not the lost connection after it.
        let mut ended = false;
        while let Ok(e) = events.recv() {
            // A kept room with nothing going on there makes no sound and no news (only what
            // ends it is handled); the open one, or one in voice or live, does.
            let here = is_open_session(&a, &mine) || mine.upgrade().is_some_and(|s| s.busy());
            // What changed is noted either way (no stale sound on coming back), heard only here.
            event_cue(&a, &room, &e, &mut heard, here);
            if let (Event::Peers(_), Some(s)) = (&e, mine.upgrade()) {
                hidden::look(&s);
            }
            match &e {
                Event::WatchEnded { streamer, reason } => come_back::watch_ended(&a, mine.upgrade().as_deref(), *streamer, reason),
                Event::LiveEnded { .. } => come_back::live_ended(&a),
                Event::Error(m) if m == protocol::temp::ENDED => come_back::left_room(&a, &room),
                _ => {}
            }
            match e {
                // A watch or our stream that ended is news wherever it was (the watch is gone
                // by the time this comes, so the room no longer counts as busy).
                Event::Error(m) if !here && m != protocol::temp::ENDED => eprintln!("rooms: (in the background) {m}"),
                // Leaving the room on purpose ends its watches; that is no news.
                Event::WatchEnded { reason, .. } if !own_end(&reason) => a.notify(format!("watch_ended:{reason}")),
                Event::Error(m) if m == protocol::temp::ENDED => {
                    ended = true;
                    a.notify(format!("temp_ended:{room}"));
                }
                Event::LiveEnded { .. } => a.notify("live_ended".into()),
                Event::RelayLevel(l) => a.notify(format!("relay_level:{}", relay_level(l))),
                Event::Error(m) => a.notify(format!("error:{m}")),
                // A room left on purpose (another one opened) ends too. That is no news, and the
                // open session is the new room's: taking it here left the new room and showed "Lost
                // the connection".
                Event::Lost if !open_soon(&a, &mine) => {
                    // A room kept in the background lost its connection: it ends.
                    let gone = {
                        let mut bg = a.background.lock().unwrap();
                        let i = bg.iter().position(|(_, s)| mine.upgrade().is_some_and(|m| Arc::ptr_eq(s, &m)));
                        i.map(|i| bg.remove(i))
                    };
                    if let Some((k, s)) = gone {
                        eprintln!("rooms: a room in the background lost its connection");
                        s.leave();
                        save_place(&k, None);
                        // A kept one joins again in the background (as a new member).
                        let kept = a.kept.lock().unwrap().iter().find(|r| r.key() == k).cloned();
                        if let Some(r) = kept.filter(|_| !ended) {
                            join_background(&a, r, std::time::Duration::from_secs(2));
                        }
                    }
                    break;
                }
                Event::Lost => {
                    // The place is gone, not the room: join it again as a new member, unless the
                    // room ended.
                    let again = !ended;
                    // Stop the stream and the watches first: dropping them while their
                    // pipelines played crashed the app (0xC0000005) when the hosting's TLS
                    // connection broke during a stream. STREAMER_DEBUG_DROP_ON_LOST keeps
                    // the old drop, the spoiled variant for the gate.
                    // Cleared before anything is taken: a Leave from then on stops the rejoin.
                    // This room and its place, together under the open room's lock and only if
                    // it is still the open one: another opened meanwhile (a kept one opens at
                    // once) is not taken, nor its place (it was rejoined as a second copy).
                    let mut gen = 0;
                    let (s, k) = {
                        let mut open = a.session.lock().unwrap();
                        if open.as_ref().is_some_and(|o| mine.upgrade().is_some_and(|m| Arc::ptr_eq(o, &m))) {
                            // Cleared here, before anything is taken: a Leave from then on stops
                            // the rejoin (not a Leave's mark on another room's rejoin).
                            a.rejoin_cancelled.store(false, std::sync::atomic::Ordering::SeqCst);
                            let s = open.take();
                            let k = a.joined.lock().unwrap().take();
                            // The rejoin's room is known at once, before the slow teardown below:
                            // a Leave meanwhile marks it left (it found no open room and no key).
                            if again {
                                if let Some(k) = &k {
                                    *a.rejoin_asks.lock().unwrap() = None;
                                    a.rejoining.store(true, std::sync::atomic::Ordering::SeqCst);
                                    *a.rejoin_key.lock().unwrap() = Some(k.clone());
                                    // From here on, not after the slow teardown: an older rejoin
                                    // whose stop was just cleared went on into its room.
                                    gen = a.rejoin_gen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                }
                            }
                            (s, k)
                        } else {
                            (None, None)
                        }
                    };
                    // Not the open one any more: stepped into the background meanwhile (another
                    // room opened between the look above and the lock); it ends there, as a
                    // room in the background that lost its connection.
                    if s.is_none() {
                        let take_bg = |a: &App| {
                            let mut bg = a.background.lock().unwrap();
                            let i = bg.iter().position(|(_, b)| mine.upgrade().is_some_and(|m| Arc::ptr_eq(b, &m)));
                            i.map(|i| bg.remove(i))
                        };
                        // A room stepping away may be between the two (as `open_soon` waits).
                        let gone = take_bg(&a).or_else(|| {
                            std::thread::sleep(std::time::Duration::from_millis(300));
                            take_bg(&a)
                        });
                        if let Some((k, b)) = gone {
                            eprintln!("rooms: a room just put in the background lost its connection");
                            b.leave();
                            save_place(&k, None);
                            let kept = a.kept.lock().unwrap().iter().find(|r| r.key() == k).cloned();
                            if let Some(r) = kept.filter(|_| !ended) {
                                join_background(&a, r, std::time::Duration::from_secs(2));
                            }
                        }
                        break;
                    }
                    // Not there: a Leave took it just now (or another room is open); no rejoin then.
                    let ours = s.is_some();
                    // The place is gone on the server: forgotten before the slow teardown (a
                    // new join of this room meanwhile keeps its own).
                    if let Some(k) = &k {
                        save_place(k, None);
                    }
                    if let Some(s) = s {
                        if std::env::var_os("STREAMER_DEBUG_DROP_ON_LOST").is_none() {
                            s.leave();
                        }
                    }
                    if let Some(k) = k {
                        if again && ours {
                            rejoin(&a, k, gen);
                        }
                    }
                    break;
                }
                _ => {}
            }
        }
    });
}

/// A kept room whose rejoin as the open one ended: it is kept in the background again.
fn keep_again(app: &Arc<App>, key: &str) {
    let r = app.kept.lock().unwrap().iter().find(|r| r.key() == key).cloned();
    if let Some(r) = r {
        join_background(app, r, std::time::Duration::from_secs(10));
    }
}

/// Joins the room of `key` (`resume_key`) again after the server lost our place: every 2 s
/// for a minute, then every 5 s for as long as what we did there may come back
/// (`come_back::OUTAGE`), unless another room is opened meanwhile. Gives up with "lost".
/// `gen`: its number (`App::rejoin_gen`), taken with the lost room, as `rejoining` and
/// `rejoin_key` were set.
fn rejoin(app: &Arc<App>, key: String, gen: u64) {
    let mut parts = key.splitn(3, '|');
    let (Some(server), Some(room), Some(name)) = (parts.next(), parts.next(), parts.next()) else { return };
    let (server, room, name) = (server.to_string(), room.to_string(), name.to_string());
    let a = app.clone();
    // Set again (an older one that just ended cleared them), unless a newer one has them.
    if a.rejoin_gen.load(std::sync::atomic::Ordering::SeqCst) == gen {
        a.rejoining.store(true, std::sync::atomic::Ordering::SeqCst);
        *a.rejoin_key.lock().unwrap() = Some(key.clone());
    }
    std::thread::spawn(move || {
        struct Clear(Arc<App>, u64);
        impl Drop for Clear {
            fn drop(&mut self) {
                if self.0.rejoin_gen.load(std::sync::atomic::Ordering::SeqCst) == self.1 {
                    *self.0.rejoin_key.lock().unwrap() = None;
                }
            }
        }
        let _clear = Clear(a.clone(), gen);
        let mut ok = false;
        let since = std::time::Instant::now();
        // STREAMER_DEBUG_NO_COME_BACK: a minute, as before (the spoiled variant).
        let limit = if std::env::var_os("STREAMER_DEBUG_NO_COME_BACK").is_some() { std::time::Duration::from_secs(60) } else { come_back::OUTAGE };
        for attempt in 1.. {
            if since.elapsed() > limit {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(if since.elapsed().as_secs() < 60 { 2 } else { 5 }));
            // A room was opened and lost its connection too between two looks here: that one is
            // being joined again now, not ours (`rejoin_cancelled` was reset for it).
            if a.rejoin_gen.load(std::sync::atomic::Ordering::SeqCst) != gen {
                eprintln!("rooms: a newer rejoin runs; not rejoining {room}");
                keep_again(&a, &key);
                return;
            }
            let open = a.session.lock().unwrap().is_some();
            let joined = a.joined.lock().unwrap().is_some();
            if open || joined {
                eprintln!("rooms: another room was opened; not rejoining {room}");
                a.rejoining.store(false, std::sync::atomic::Ordering::SeqCst);
                keep_again(&a, &key);
                return;
            }
            if a.rejoin_cancelled.load(std::sync::atomic::Ordering::SeqCst) || a.left_rooms.lock().unwrap().contains(&key) {
                eprintln!("rooms: left; not rejoining {room}");
                a.rejoining.store(false, std::sync::atomic::Ordering::SeqCst);
                // Cancelled by a kept room opened at once (`do_connect_unless`): this one stays
                // kept. A Leave marked it left: nothing then.
                keep_again(&a, &key);
                return;
            }
            match do_connect_unless(&a, &server, &room, &name, None, Some(&a.rejoin_cancelled)) {
                Ok(()) => {
                    eprintln!("rooms: rejoined {room} as a new member (attempt {attempt})");
                    ok = true;
                    break;
                }
                // Left on purpose, or another room opened: no "lost" news.
                Err(e) if e == "left meanwhile" => {
                    eprintln!("rooms: left while rejoining {room}");
                    a.rejoining.store(false, std::sync::atomic::Ordering::SeqCst);
                    // Another room opened meanwhile: a saved one stays in the background. (Left
                    // by the user: marked so, and not kept.)
                    keep_again(&a, &key);
                    return;
                }
                Err(e) => {
                    eprintln!("rooms: rejoining {room}: {e}");
                    if a.rejoin_gen.load(std::sync::atomic::Ordering::SeqCst) == gen {
                        *a.rejoin_asks.lock().unwrap() = group::another(&e);
                    }
                }
            }
        }
        a.rejoining.store(false, std::sync::atomic::Ordering::SeqCst);
        if !ok {
            a.notify("lost".into());
            keep_again(&a, &key);
        }
    });
}

/// Room codes of the rooms kept in the background with something going on there (voice, a
/// stream, a watch): the rail marks those. Saved rooms that are only connected are not listed.
fn background_rooms(app: &App) -> Vec<String> {
    app.background.lock().unwrap().iter().filter(|(_, s)| s.busy()).map(|(_, s)| s.room.clone()).collect()
}

/// Hides (or shows again) a room's video inside the main window. A video popped out into a
/// window of its own is not touched by this (`present::place` ignores `hidden` for it).
fn set_videos_hidden(s: &Session, hidden: bool) {
    for w in s.watching() {
        if let Some(win) = &w.viewer.window {
            win.set_hidden(hidden);
        }
    }
}

/// The open room steps aside for another: watching or streaming there, it stays connected
/// in the background (its video hidden); otherwise its connection closes with no Leave, so
/// the server keeps the place 20 s and coming back takes it again. A direct connection ends.
fn step_away(app: &App) {
    if app.direct.lock().unwrap().is_some() {
        // Another room opened over a direct connection: not the room before it, then.
        app.direct_return.lock().unwrap().take();
        leave_for_good(app, std::time::Duration::from_millis(300));
        return;
    }
    // Into the background under the open room's lock: a look meanwhile (`room_alive`, a lost
    // connection's handler) finds it open or in the background, never in neither.
    let mut open = app.session.lock().unwrap();
    let s = open.take();
    let key = app.joined.lock().unwrap().take();
    let (Some(s), Some(key)) = (s, key) else { return };
    // A room whose voice is rejoining after a settings change has no voice for that moment:
    // it is still busy (closed, the voice was lost without a word).
    // Both marks are held until it is in the background: a rejoin or a join that ended in between
    // did not find it there to close, and it stayed online with nothing to do.
    let rejoining = app.voice_rejoining.lock().unwrap();
    let joining = app.voice_joining.lock().unwrap();
    // Or its voice is being joined by the user right now (no voice yet).
    let coming = rejoining.as_ref().is_some_and(|(_, r)| Arc::ptr_eq(r, &s)) || joining.iter().any(|j| Arc::ptr_eq(j, &s));
    if s.busy() || coming || is_kept(app, &key) {
        eprintln!("rooms: {} stays connected in the background", s.room);
        app.background.lock().unwrap().push((key, s.clone()));
        drop((joining, rejoining, open));
        set_videos_hidden(&s, true);
    } else {
        drop((joining, rejoining, open));
        eprintln!("rooms: {} closed, place kept", s.room);
        leave_off_thread(Some(&key), move || s.close_keeping_place());
    }
}

/// Watching or streaming in the open room ends it in the background rooms (one room at a
/// time), which then close keeping their place.
fn quiet_background(app: &App) {
    come_back::active_here(app);
    // Looked at in place: a room taken out of the list meanwhile looked "not present" to a
    // background join, which then joined it a second time.
    let rooms: Vec<(String, Arc<Session>)> = app.background.lock().unwrap().clone();
    for (k, s) in rooms {
        // Kept rooms only stop what they did there; they stay connected.
        if is_kept(app, &k) {
            if s.busy() {
                eprintln!("rooms: {} stops in the background (now active here)", s.room);
                s.leave_activity();
            }
            continue;
        }
        let gone = {
            let mut bg = app.background.lock().unwrap();
            bg.iter().position(|(_, b)| Arc::ptr_eq(b, &s)).map(|i| bg.remove(i))
        };
        if gone.is_none() {
            continue;
        }
        eprintln!("rooms: {} stops in the background (now active here)", s.room);
        s.leave_activity();
        leave_off_thread(Some(&k), move || s.close_keeping_place());
    }
}

/// Leaves a room kept in the background (taken off the list, renamed).
pub fn leave_background(app: &App, room: &str) {
    come_back::left_room(app, room);
    let gone: Vec<(String, Arc<Session>)> = {
        let mut bg = app.background.lock().unwrap();
        let (gone, keep) = std::mem::take(&mut *bg).into_iter().partition(|(_, s)| s.room == room);
        *bg = keep;
        gone
    };
    for (k, s) in gone {
        leave_off_thread(Some(&k.clone()), move || {
            s.leave_and_wait(std::time::Duration::from_millis(300));
            save_place(&k, None);
        });
    }
}

/// The app quits: every room is left, the open one and those in the background.
pub fn leave_everything(app: &App, wait: std::time::Duration) {
    app.quitting.store(true, std::sync::atomic::Ordering::SeqCst);
    // First: an update's installer ends the app soon.
    come_back::quit(app);
    // Texts waiting for a file sent before them: the box is empty, they were nowhere else.
    queue::run_brief(std::time::Duration::from_secs(2));
    devices::leave();
    let rooms: Vec<(String, Arc<Session>)> = std::mem::take(&mut *app.background.lock().unwrap());
    // All at once, each on its own thread; then waited for (the app ends after this).
    for (k, s) in rooms {
        leave_off_thread(Some(&k.clone()), move || {
            s.leave_and_wait(wait);
            save_place(&k, None);
        });
    }
    leave_for_good(app, wait);
    wait_all_left(wait + std::time::Duration::from_secs(4));
    state_written();
}

/// `is_open_session`, for a lost connection: a room taken out of the background a moment ago
/// may not be installed as the open one yet; it is looked at again shortly before it counts as
/// not open.
fn open_soon(app: &App, mine: &std::sync::Weak<Session>) -> bool {
    if is_open_session(app, mine) {
        return true;
    }
    let in_bg = |app: &App| mine.upgrade().is_some_and(|m| app.background.lock().unwrap().iter().any(|(_, s)| Arc::ptr_eq(s, &m)));
    if in_bg(app) {
        return false;
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    is_open_session(app, mine)
}

/// Whether `mine` is the open session (not one left for another room).
fn is_open_session(app: &App, mine: &std::sync::Weak<Session>) -> bool {
    let Some(mine) = mine.upgrade() else { return false };
    app.session.lock().unwrap().as_ref().is_some_and(|s| Arc::ptr_eq(s, &mine))
}

/// "Go offline here" (0.5): the room is left, open or kept in the background (no chat links,
/// nobody sees us there), and stays offline until the user opens it again (also after a
/// restart: the left mark is saved). STREAMER_DEBUG_OFFLINE_KEEPS: only left, as a Leave of
/// another room would (the spoiled variant: a background room was joined again).
pub fn go_offline(app: &Arc<App>, server: &str, room: &str, name: &str) {
    let key = resume_key(built_in().unwrap_or(server), room, name);
    let open = app.joined.lock().unwrap().as_deref() == Some(key.as_str());
    let keeps = std::env::var_os("STREAMER_DEBUG_OFFLINE_KEEPS").is_some();
    if open && !keeps {
        leave(app);
    } else if open {
        leave_for_good(app, std::time::Duration::from_millis(300));
    } else {
        if !keeps {
            set_left(app, &key, true);
        }
        leave_background(app, room);
    }
    eprintln!("rooms: {room} offline");
}

/// Whether the user went offline in this room (left it on purpose, not opened since).
pub fn is_offline(app: &App, server: &str, room: &str, name: &str) -> bool {
    load_left(app);
    app.left_rooms.lock().unwrap().contains(&resume_key(built_in().unwrap_or(server), room, name))
}
/// The user's Leave: the open room (or the one being joined again) is left, and stays offline
/// (not kept in the background, also after a restart) until it is opened again. Quitting, a
/// direct connection or a rename leave too, without that mark.
pub fn leave(app: &App) {
    // Read under the open room's lock, as the lost-connection handler moves them (session,
    // joined, then the rejoin's key): never between the two.
    let (key, rejoining) = {
        let _open = app.session.lock().unwrap();
        (app.joined.lock().unwrap().clone(), app.rejoin_key.lock().unwrap().clone())
    };
    let was_direct = app.direct.lock().unwrap().is_some();
    leave_for_good(app, std::time::Duration::from_millis(300));
    // Leaving a direct connection made from a private chat: back to the room before it.
    if was_direct {
        direct_come_back(app);
    }
    // The room being joined again only when no room is open: with one open, the Leave is
    // that room's (a kept room whose connection broke is not left by it).
    if let Some(k) = key.or(rejoining) {
        set_left(app, &k, true);
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Sources {
    pub monitors: Vec<media::platform::MonitorInfo>,
    pub windows: Vec<media::platform::WindowInfo>,
}

pub fn dev_sources() -> bool {
    std::env::var_os("STREAMER_APP_DEV_SOURCES").is_some()
}

pub fn sources() -> Sources {
    // STREAMER_DEBUG_SOURCES_SLOW_MS=<ms>: the listing takes that much longer (tests).
    if let Some(ms) = std::env::var("STREAMER_DEBUG_SOURCES_SLOW_MS").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let monitors = monitor_sources();
    // Test runs show test entries only, never the user's own window titles.
    let mut windows = if dev_sources() { dev_windows() } else { media::platform::windows() };
    let settings = match state_load().remove("settings") {
        Some(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    };
    games::classify(&mut windows, &games::Marks::from_settings(&settings));
    Sources { monitors, windows }
}

fn monitor_sources() -> Vec<media::platform::MonitorInfo> {
    let mut monitors = media::platform::monitors();
    // Tests only: a moving test pattern instead of a real screen, so test runs never
    // capture the user's desktop. Its id is 0.
    if dev_sources() {
        monitors = vec![media::platform::MonitorInfo { handle: 0, name: "Test pattern".into(), width: 1920, height: 1080, primary: true, x: 0, y: 0 }];
        // Tests only: STREAMER_APP_DEV_MONITORS="X,Y,W,H;..." adds monitors (picker layout
        // only; they cannot be streamed).
        if let Ok(v) = std::env::var("STREAMER_APP_DEV_MONITORS") {
            for (i, m) in v.split(';').enumerate() {
                let n: Vec<i32> = m.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if let [x, y, width, height] = n[..] {
                    monitors.push(media::platform::MonitorInfo { handle: i as u64 + 1, name: format!("Test monitor {}", i + 2), width, height, primary: false, x, y });
                }
            }
        }
    }
    monitors
}

/// First id of the windows from STREAMER_APP_DEV_WINDOWS: they stream the test pattern.
const DEV_WINDOW_IDS: u64 = 1000;
/// Tests only: the test window last streamed (its test pattern), for what runs (`golive_of`).
static DEV_LIVE_WINDOW: Mutex<Option<u64>> = Mutex::new(None);

/// Tests only: the window list. STREAMER_APP_DEV_WINDOWS="title|exe|path|fullscreen|minimized;..."
/// gives it (ids 1000, 1001... in that order, as if the first were the most recently
/// active; they stream the test pattern), else one "Test game window" (id 0).
fn dev_windows() -> Vec<media::platform::WindowInfo> {
    let Ok(v) = std::env::var("STREAMER_APP_DEV_WINDOWS") else {
        return vec![media::platform::WindowInfo { hwnd: 0, title: "Test game window".into(), pid: 0, exe: "game.exe".into(), path: String::new(), fullscreen: false, game: false, shown: false, minimized: false, width: 2560, height: 1440 }];
    };
    v.split(';')
        .filter(|x| !x.trim().is_empty())
        .enumerate()
        .map(|(i, x)| {
            let f: Vec<&str> = x.split('|').collect();
            let get = |n: usize| f.get(n).copied().unwrap_or("").to_string();
            media::platform::WindowInfo {
                hwnd: DEV_WINDOW_IDS + i as u64,
                title: get(0),
                // Its own process: "app" sound from a window that is no program.
                pid: std::process::id(),
                exe: get(1),
                path: get(2),
                fullscreen: get(3) == "1",
                game: false,
                shown: false,
                minimized: get(4) == "1",
                width: 1920,
                height: 1080,
            }
        })
        .collect()
}

pub fn video_window(app: &App, streamer: u64) -> Option<media::videoproc::VideoWindow> {
    let s = app.session.lock().unwrap().clone()?;
    s.watching().into_iter().find(|w| w.streamer == streamer)?.viewer.window.clone()
}

/// What to do with a stream's video window: "show", "fullscreen" (on), "windowed",
/// "toggle_fullscreen", "topmost" (on), "not_topmost", "overlay", "no_overlay",
/// "pop_out" or "pop_in".
pub fn video_window_do(app: &App, streamer: u64, action: &str) -> Result<(), String> {
    let w = video_window(app, streamer).ok_or("no video window for this stream")?;
    match action {
        "show" => w.show(),
        "fullscreen" => w.set_fullscreen(true),
        "windowed" => w.set_fullscreen(false),
        "toggle_fullscreen" => w.toggle_fullscreen(),
        "topmost" => w.set_topmost(true),
        "not_topmost" => w.set_topmost(false),
        "overlay" => w.set_overlay(true),
        "pop_out" => w.set_popped(true),
        "pop_in" => w.set_popped(false),
        "no_overlay" => w.set_overlay(false),
        "badge" => w.set_badge(true),
        "no_badge" => w.set_badge(false),
        _ => return Err(format!("unknown window action {action}")),
    }
    Ok(())
}

/// Where a stream's video goes in the main window, in physical pixels of its client area;
/// None: not on screen.
pub fn video_place(app: &App, streamer: u64, rect: Option<(i32, i32, i32, i32)>) {
    video_place_z(app, streamer, rect, false);
}

/// As `video_place`; `under`: below the other videos (the theater's big one, under its small
/// ones, whatever order their processes place them in).
pub fn video_place_z(app: &App, streamer: u64, rect: Option<(i32, i32, i32, i32)>, under: bool) {
    let Some(w) = video_window(app, streamer) else { return };
    w.place_z(rect, under);
}

static STREAM_SOUND_CHANGED: Mutex<Option<(bool, u32)>> = Mutex::new(None);

/// The sound new watches start with (muted, volume in percent), and from now on every change
/// of a stream's sound is kept for `take_stream_sound_change`.
pub fn stream_sound_init(muted: bool, volume: u32) {
    media::viewer::set_sound_default(muted, volume);
    media::viewer::on_sound_change(Box::new(|m, v| *STREAM_SOUND_CHANGED.lock().unwrap() = Some((m, v))));
}

/// The last change of a stream's sound since the previous call, to save.
pub fn take_stream_sound_change() -> Option<(bool, u32)> {
    // STREAMER_DEBUG_NO_SOUND_SAVE: never saved (the spoiled variant).
    if std::env::var_os("STREAMER_DEBUG_NO_SOUND_SAVE").is_some() {
        return None;
    }
    STREAM_SOUND_CHANGED.lock().unwrap().take()
}

/// Sound of one watched stream off or on.
pub fn set_muted(app: &App, streamer: u64, muted: bool) -> Result<(), String> {
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    let w = s.watching().into_iter().find(|w| w.streamer == streamer).ok_or("not watching this stream")?;
    w.viewer.set_muted(muted);
    Ok(())
}

/// A watch whose video window does not keep up: it shows fewer frames than come, and they come
/// evenly (no gap of three frames' time). After a gap the network lets a bunch go at once, and
/// only the newest of it is shown: nothing is wrong with the window then.
pub fn throttled(w: &sampler::WatchStats) -> bool {
    w.received_fps > 20.0 && w.shown_fps < w.received_fps * 0.8 && w.gap_max_ms > 0.0 && w.gap_max_ms < 3000.0 / w.received_fps
}

#[cfg(test)]
mod throttled_tests {
    use super::*;

    fn watch(received_fps: f64, shown_fps: f64, gap_max_ms: f64) -> sampler::WatchStats {
        sampler::WatchStats { received_fps, shown_fps, gap_max_ms, ..Default::default() }
    }

    #[test]
    fn only_a_window_behind_an_even_stream() {
        assert!(throttled(&watch(60.0, 25.0, 22.0)));
        assert!(throttled(&watch(30.0, 15.0, 40.0)));
        assert!(!throttled(&watch(60.0, 58.0, 22.0)));
        // A hold of the network, then what it held at once.
        assert!(!throttled(&watch(60.0, 40.0, 300.0)));
        // Not known yet how they come.
        assert!(!throttled(&watch(60.0, 25.0, 0.0)));
    }
}

/// The notice over each watched video (`present::Window::set_notice`): `notices` by
/// streamer; the others' cleared.
/// Watches kept in background rooms (a popped-out window still shows) are cleared too: their
/// stats are not in the snapshot, and a notice on when the room went to the background stayed.
pub fn video_notices(app: &App, notices: &[(u64, String)]) {
    // (Ids are a room's own: a background room's watch is never matched to the open one's.)
    let background: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    for w in background.iter().flat_map(|s| s.watching()) {
        if let Some(win) = &w.viewer.window {
            win.set_notice("");
        }
    }
    let Some(s) = app.session.lock().unwrap().clone() else { return };
    for w in s.watching() {
        if let Some(win) = &w.viewer.window {
            win.set_notice(notices.iter().find(|(id, _)| *id == w.streamer).map(|(_, t)| t.as_str()).unwrap_or(""));
        }
    }
}

/// The room's newest messages over the watched video of `main` (the stream-first layout); the
/// others', and those of watches kept in background rooms, cleared. Only a change is sent.
pub fn video_chat(app: &App, main: Option<u64>, lines: &[(String, String)]) {
    let background: Vec<Arc<Session>> = app.background.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    for w in background.iter().flat_map(|s| s.watching()) {
        if let Some(win) = &w.viewer.window {
            win.set_chat(&[]);
        }
    }
    let Some(s) = app.session.lock().unwrap().clone() else { return };
    for w in s.watching() {
        if let Some(win) = &w.viewer.window {
            win.set_chat(if Some(w.streamer) == main { lines } else { &[] });
        }
    }
}

/// The highlighted one of several watched streams plays at its volume, the others quieter
/// (`Viewer::set_ducked`); one watch, or none highlighted: all at their volume.
/// STREAMER_DEBUG_NO_DUCK: never quieter (the spoiled variant).
pub fn stage_focus(app: &App, focus: Option<u64>) {
    let Some(s) = app.session.lock().unwrap().clone() else { return };
    let watching = s.watching();
    let many = watching.len() > 1 && std::env::var_os("STREAMER_DEBUG_NO_DUCK").is_none();
    for w in &watching {
        w.viewer.set_ducked(many && focus.is_some_and(|f| f != w.streamer));
    }
}

/// What was done on each watched picture so far: clicks (the app highlights the stream
/// clicked last), mouse moves and presses of T (its theater mode).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoInput {
    pub streamer: u64,
    pub clicks: u64,
    pub moves: u64,
    pub theater_keys: u64,
    /// Presses of L (the longer delay offer taken from the video, fullscreen too).
    pub offer_keys: u64,
}

pub fn video_input(app: &App) -> Vec<VideoInput> {
    let Some(s) = app.session.lock().unwrap().clone() else { return vec![] };
    s.watching()
        .iter()
        .map(|w| {
            let (moves, theater_keys) = w.viewer.moves_and_keys();
            VideoInput { streamer: w.streamer, clicks: w.viewer.clicks(), moves, theater_keys, offer_keys: w.viewer.offer_keys() }
        })
        .collect()
}

/// When the streams watched now, in any room, stalled noticeably (`ViewerStats::big_stalls`). A
/// watch that ended takes its own along.
pub fn stream_stalls(app: &App) -> Vec<std::time::Instant> {
    devices::sessions(app).iter().flat_map(|s| s.watching()).flat_map(|w| w.viewer.stats.big_stalls()).collect()
}

/// Tests: counts `n` noticeable stalls more on one stream watched in the open room.
pub fn test_stalls(app: &App, n: usize) {
    let Some(s) = app.session.lock().unwrap().clone() else { return };
    if let Some(w) = s.watching().first() {
        (0..n).for_each(|_| w.viewer.stats.note_big_stall());
    }
}

/// Hides all video inside the main window while a dialog is open over it.
pub fn videos_hidden(app: &App, hidden: bool) {
    let Some(s) = app.session.lock().unwrap().clone() else { return };
    for w in s.watching() {
        if let Some(win) = &w.viewer.window {
            win.set_hidden(hidden);
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct Thumb {
    pub id: u64,
    /// A `data:` URL, None when there is nothing to show (a minimized window).
    pub image: Option<String>,
    pub icon: Option<String>,
}

/// Pictures for the source picker. Slow: run it off the UI thread.
pub fn thumbnails(kind: &str, ids: Vec<u64>) -> Vec<Thumb> {
    // Diagnosis only: STREAMER_APP_THUMBS=off|monitors|windows limits which pictures are taken.
    let only = std::env::var("STREAMER_APP_THUMBS").unwrap_or_default();
    let skip = match only.as_str() {
        "off" => true,
        "monitors" => kind == "window",
        "windows" => kind != "window",
        _ => false,
    };
    if skip {
        return ids.into_iter().map(|id| Thumb { id, image: None, icon: None }).collect();
    }
    ids.into_iter()
        .map(|id| {
            if id == 0 && dev_sources() {
                return Thumb { id, image: Some(media::thumbs::test_pattern(256, 144)), icon: None };
            }
            match kind {
                "window" => Thumb { id, image: media::thumbs::window(id, 256, 144), icon: media::thumbs::icon(id, 20) },
                _ => Thumb { id, image: media::thumbs::monitor(id, 256, 144), icon: None },
            }
        })
        .collect()
}

#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct GoLive {
    /// "monitor" or "window".
    pub kind: String,
    /// HMONITOR or HWND.
    pub id: u64,
    /// "system", "app" or "none".
    pub audio: String,
    pub audio_pid: Option<u32>,
    /// The whole system's sound leaves out these programs (executable names).
    #[serde(default)]
    pub audio_exclude: Vec<String>,
    /// "1440p60" etc.
    pub mode: String,
    pub kbit: u32,
    /// "h264" or "h265"; H.265 when missing.
    #[serde(default)]
    pub codec: Option<String>,
}

fn live_config(req: &GoLive) -> Result<HostConfig, String> {
    *DEV_LIVE_WINDOW.lock().unwrap() = None;
    let source = match req.kind.as_str() {
        "window" if dev_sources() && req.id >= DEV_WINDOW_IDS && std::env::var_os("STREAMER_APP_DEV_WINDOWS").is_some() => {
            *DEV_LIVE_WINDOW.lock().unwrap() = Some(req.id);
            Source::Bars
        }
        "window" => Source::Window { hwnd: req.id },
        _ if req.id == 0 && dev_sources() => Source::Bars,
        _ => Source::Monitor { handle: req.id },
    };
    Ok(HostConfig {
        mode: VideoMode::parse(&req.mode)?,
        kbit: req.kbit,
        codec: req.codec.as_deref().map(Codec::parse).transpose()?.unwrap_or(Codec::H265),
        keyframe_secs: 2,
        audio: req.audio != "none",
        audio_pid: if req.audio == "app" { req.audio_pid } else { None },
        audio_exclude: req.audio_exclude.clone(),
        source,
    })
}

/// `go_live`: no hardware encoder works.
pub const NO_ENCODER: &str = "No video encoder works on this computer now. If the graphics card or its driver was changed, restart Backseat.";

/// Starts streaming in the room open now, after what was asked of the stream before. Blocks.
pub fn go_live(app: &Arc<App>, req: GoLive) -> Result<(), String> {
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    let app = app.clone();
    in_queue(queue::Group::Stream, move || go_live_now(&app, s, req))
}

fn go_live_now(app: &Arc<App>, s: Arc<Session>, req: GoLive) -> Result<(), String> {
    // Another room opened before its turn came: it must not start there.
    let is_open = |s: &Arc<Session>| app.session.lock().unwrap().as_ref().is_some_and(|o| Arc::ptr_eq(o, s));
    if !is_open(&s) {
        return Err("not in a room".into());
    }
    let ways = s.chat().map(|c| c.stream_ways()).unwrap_or_default();
    // Without those of our own devices that it cannot reach: the dialog leaves them out too, and
    // would not say why. The same for members who are not shown.
    let ours = chats::our_devices(&s.room);
    let unseen: Vec<u64> = s.peers().iter().filter(|p| p.hidden).map(|p| p.id).collect();
    if reaches_nobody(told_ways(ways, &ours, &unseen), &hidden::waiting(&s)) {
        return Err(NOBODY_TO_STREAM.into());
    }
    let mut cfg = live_config(&req)?;
    // STREAMER_DEBUG_NO_ENCODER_CHECK: what worked as the app started, as before (spoiled).
    if std::env::var_os("STREAMER_DEBUG_NO_ENCODER_CHECK").is_none() {
        let codec = media::platform::codec_now(cfg.codec).ok_or(NO_ENCODER)?;
        if codec != cfg.codec {
            eprintln!("live: no {} encoder works now, {} instead", cfg.codec.short(), codec.short());
            cfg.codec = codec;
        }
        // (The look at the encoders takes a moment.)
        if !is_open(&s) {
            return Err("not in a room".into());
        }
    }
    // Only now, when nothing is in our stream's way: what goes on in another room ends for it.
    quiet_background(app);
    eprintln!("live: {}x{}@{} {} kbit/s {} audio {}", cfg.mode.width, cfg.mode.height, cfg.mode.fps, cfg.kbit, cfg.codec.short(), if !cfg.audio { "none" } else if cfg.audio_pid.is_some() { "app" } else { "system" });
    s.start_streaming(cfg).inspect_err(|e| eprintln!("go_live failed: {e}"))?;
    chats::push_event(&s.room, chat::push::STREAM);
    Ok(())
}

/// Changes the running stream (source, quality, which program's sound); viewers stay. Blocks.
pub fn update_live(app: &Arc<App>, req: GoLive) -> Result<(), String> {
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    in_queue(queue::Group::Stream, move || update_live_now(s, req))
}

fn update_live_now(s: Arc<Session>, req: GoLive) -> Result<(), String> {
    let h = s.host().ok_or("not live")?;
    let cfg = live_config(&req)?;
    h.reconfigure(cfg).inspect_err(|e| eprintln!("update_live failed: {e}"))
}

/// The running stream's settings as a go-live request (None: not live), so a change can
/// start from them.
pub fn live_now(app: &App) -> Option<GoLive> {
    let s = app.session.lock().unwrap().clone()?;
    golive_of(&s)
}

/// The room we stream in: the open one, or one kept in the background (switched away from
/// while live). One at a time (`quiet_background`).
pub fn live_session(app: &App) -> Option<Arc<Session>> {
    let open = app.session.lock().unwrap().clone().filter(|s| s.host().is_some());
    open.or_else(|| app.background.lock().unwrap().iter().find(|(_, s)| s.host().is_some()).map(|(_, s)| s.clone()))
}

/// Rooms where we watch someone: the open one and those kept in the background.
pub fn watching_rooms(app: &App) -> Vec<String> {
    let open = app.session.lock().unwrap().clone().filter(|s| !s.watching().is_empty()).map(|s| s.room.clone());
    let bg: Vec<String> = app.background.lock().unwrap().iter().filter(|(_, s)| !s.watching().is_empty()).map(|(_, s)| s.room.clone()).collect();
    open.into_iter().chain(bg).collect()
}

/// Our stream wherever it runs (`live_session`): its room code and settings.
pub fn live_anywhere(app: &App) -> Option<(String, GoLive)> {
    let s = live_session(app)?;
    Some((s.room.clone(), golive_of(&s)?))
}

/// Stops our stream wherever it runs. A room in the background kept only for it has nothing
/// left to do there: it closes keeping its place, as one switched away from idle does. After
/// what was asked of the stream before; the answer comes once it has stopped.
pub fn end_live_anywhere(app: &Arc<App>) -> Receiver<()> {
    let app = app.clone();
    queue::add(queue::Group::Stream, move || end_live_now(&app))
}

fn end_live_now(app: &App) {
    let Some(s) = live_session(app) else { return come_back::live_ended(app) };
    // Before too: stopping takes a moment, and it must not start again meanwhile.
    come_back::live_ended(app);
    s.stop_streaming();
    come_back::live_ended(app);
    close_if_idle_after(app, &s, "its stream stopped");
}

fn golive_of(s: &Session) -> Option<GoLive> {
    let c = s.host()?.cfg();
    let (kind, id) = match c.source {
        Source::Window { hwnd } => ("window", hwnd),
        Source::Monitor { handle } => ("monitor", handle),
        // The test pattern: a test window's (STREAMER_APP_DEV_WINDOWS) if one was asked for.
        _ => DEV_LIVE_WINDOW.lock().unwrap().map_or(("monitor", 0), |id| ("window", id)),
    };
    let audio = if !c.audio { "none" } else if c.audio_pid.is_some() { "app" } else { "system" };
    Some(GoLive {
        kind: kind.into(),
        id,
        audio: audio.into(),
        audio_pid: c.audio_pid,
        audio_exclude: c.audio_exclude.clone(),
        mode: format!("{}p{}", c.mode.height, c.mode.fps),
        kbit: c.kbit,
        codec: Some(c.codec.short().to_string()),
    })
}

/// Sound level of one watched stream, 0..1.
pub fn set_stream_volume(app: &App, streamer: u64, v: f32) -> Result<(), String> {
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    let w = s.watching().into_iter().find(|w| w.streamer == streamer).ok_or("not watching this stream")?;
    w.viewer.set_volume(v);
    Ok(())
}

fn relay_level(l: protocol::relay::Level) -> &'static str {
    use protocol::relay::Level;
    match l {
        Level::Normal => "normal",
        Level::Warn => "warn",
        Level::Limited => "limited",
        Level::Off => "off",
    }
}

/// A watch we ended ourselves (Stop, closing its window, leaving the room) needs no notice;
/// "the stream ended: stopped" showed after the viewer's own Stop.
fn own_end(reason: &str) -> bool {
    let own: &[&str] = &["left the room", "stopped", "window closed"];
    own.contains(&reason)
}

#[cfg(test)]
mod hidden_stream_tests {
    use super::{reaches_nobody, told_ways};

    /// Alone as far as we see: a stream may start, as with nobody here.
    #[test]
    fn one_not_shown_does_not_refuse_our_stream() {
        assert!(reaches_nobody(told_ways([(7, false)], &[], &[]), &[]));
        assert!(!reaches_nobody(told_ways([(7, false)], &[], &[7]), &[]));
        assert!(reaches_nobody(told_ways([(7, true), (8, false)], &[], &[7]), &[]), "as the button says");
        assert!(!reaches_nobody(told_ways([(7, false)], &[7], &[]), &[]));
    }

    #[test]
    fn one_who_waits_for_us_to_be_shown_may_watch() {
        assert!(reaches_nobody([Some(false)], &[]));
        assert!(!reaches_nobody([Some(false)], &["Old".into()]));
    }
}

#[cfg(test)]
mod my_link_tests {
    #[test]
    fn nothing_watched_is_a_plain_zero() {
        assert_eq!(format!("{:.1}", super::down_mbit(&[])), "0.0");
    }
}

#[cfg(test)]
mod own_end_tests {
    #[test]
    fn only_the_streamers_end_is_told() {
        for r in ["stopped", "window closed", "left the room"] {
            assert!(super::own_end(r), "{r} was told");
        }
        for r in ["the streamer stopped", "the streamer left"] {
            assert!(!super::own_end(r), "{r} was not told");
        }
    }
}

/// The streamer's own small picture: on while the window is in front, off otherwise.
/// Not live: nothing to do.
/// Our stream's preview on or off. Done on a thread of its own, the latest wish only: before
/// the first viewer turning it on starts the capture (and off stops it), which takes up to
/// hundreds of ms; the window asks every 150 ms and never waits for it.
pub fn set_preview(app: &App, on: bool) {
    let s = app.session.lock().unwrap().clone();
    let Some(h) = s.and_then(|s| s.host()) else { return };
    static WORKER: Mutex<Option<std::sync::mpsc::Sender<(Arc<media::host::Host>, bool)>>> = Mutex::new(None);
    let mut w = WORKER.lock().unwrap();
    let tx = w.get_or_insert_with(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(Arc<media::host::Host>, bool)>();
        let _ = std::thread::Builder::new().name("preview".into()).spawn(move || {
            while let Ok(mut job) = rx.recv() {
                // Only the latest wish counts.
                while let Ok(next) = rx.try_recv() {
                    job = next;
                }
                // A panic ends only this call: the preview still turns on and off later.
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.0.set_preview(job.1))) {
                    Ok(Err(e)) => eprintln!("preview: {e}"),
                    Err(_) => eprintln!("preview: the call panicked; going on"),
                    Ok(Ok(())) => {}
                }
            }
        });
        tx
    });
    let _ = tx.send((h, on));
}

/// Our stream's preview shown big (960x540) or small (`Host::set_preview_big`).
pub fn set_preview_big(app: &App, big: bool) {
    let s = app.session.lock().unwrap().clone();
    if let Some(h) = s.and_then(|s| s.host()) {
        h.set_preview_big(big);
    }
}

/// The latest small picture of our own stream since the last call (width, height, BGRA).
pub fn preview_frame(app: &App) -> Option<(u32, u32, Vec<u8>)> {
    let s = app.session.lock().unwrap().clone()?;
    s.host()?.preview_frame()
}

/// A watch's settings: the stream's sound through the shared output only if asked
/// (`VoiceSettings::stream_echo`).
fn viewer_config(app: &App) -> ViewerConfig {
    ViewerConfig { shared_audio: app.voice_settings.lock().unwrap().stream_echo, ..Default::default() }
}

/// Watches a streamer in the open room. Blocks: run it off the UI thread (creating the
/// video window inside the main window waits for that thread).
pub fn watch(app: &App, streamer: u64, quality: Option<String>) -> Result<(), String> {
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    quiet_background(app);
    s.watch(streamer, viewer_config(app), quality).inspect_err(|e| eprintln!("watch failed: {e}"))?;
    Ok(())
}

pub fn unwatch(app: &App, streamer: u64) {
    come_back::unwatched(app, streamer);
    let s = app.session.lock().unwrap().clone();
    if let Some(s) = s {
        s.unwatch(streamer);
    }
}

pub fn set_quality(app: &App, streamer: u64, quality: &str) -> Result<(), String> {
    // Checked here so a typo shows in the UI instead of being dropped by the host.
    let any = Quality::new(VideoMode::parse("1440p60")?, 50000);
    Quality::parse_request(quality, any)?;
    let s = app.session.lock().unwrap().clone().ok_or("not in a room")?;
    s.set_watch_quality(streamer, quality);
    Ok(())
}

/// Tests only, so a run needs no clicks:
/// STREAMER_APP_AUTOJOIN="ws://...;room;name" joins at launch;
/// STREAMER_APP_AUTOLIVE="1080p60;8000" then streams the test pattern (needs dev sources);
/// a third field "monitor" streams the primary monitor, "window:HWND" that window without sound
/// ("window:HWND,OTHER@S": the other one from S seconds on), a fourth sets the codec
/// ("1080p60;8000;bars;h264");
/// STREAMER_APP_AUTOWATCH="streamer name;720p30 2000" then watches that streamer.
pub fn automate(app: &Arc<App>) {
    let Ok(join) = std::env::var("STREAMER_APP_AUTOJOIN") else { return };
    let app = app.clone();
    std::thread::spawn(move || {
        let p: Vec<&str> = join.split(';').collect();
        if p.len() != 3 {
            return;
        }
        // Video windows go inside the main window, which may not exist yet this early.
        for _ in 0..100 {
            if media::present::default_parent() != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        // A build with a fixed server goes there, like the join screen does.
        if let Err(e) = do_connect(&app, built_in().unwrap_or(p[0]), p[1], p[2], None) {
            app.notify(format!("error:{e}"));
            return;
        }
        if let Ok(live) = std::env::var("STREAMER_APP_AUTOLIVE") {
            let p: Vec<&str> = live.split(';').collect();
            let (mode, kbit) = (p.first().copied().unwrap_or("1080p60"), p.get(1).copied().unwrap_or("8000"));
            // A third field "monitor" streams the primary real monitor instead of the test pattern.
            let of = p.get(2).copied().unwrap_or("");
            let mut other = None;
            let id = if let Some(w) = of.strip_prefix("window:") {
                let (first, then) = w.split_once(',').unwrap_or((w, ""));
                other = then.split_once('@').and_then(|(h, s)| Some((h.parse::<u64>().ok()?, s.parse::<u64>().ok()?)));
                first.parse().unwrap_or(0)
            } else if of == "monitor" {
                media::platform::monitors().into_iter().find(|m| m.primary).map(|m| m.handle).unwrap_or(0)
            } else {
                // The test pattern exists only with dev sources; without them id 0 would be
                // the real primary monitor (and the real system sound), which a test must
                // never stream by accident. Ask for "monitor" to mean that.
                if !dev_sources() {
                    app.notify("error:STREAMER_APP_AUTOLIVE: the test pattern needs STREAMER_APP_DEV_SOURCES (or \"monitor\" for the real screen)".into());
                    return;
                }
                0
            };
            let (kind, audio) = if of.starts_with("window:") { ("window", "none") } else { ("monitor", "system") };
            let req = GoLive { kind: kind.into(), id, audio: audio.into(), audio_pid: None, audio_exclude: Vec::new(), mode: mode.into(), kbit: kbit.parse().unwrap_or(8000), codec: p.get(3).map(|c| c.to_string()) };
            if let Err(e) = go_live(&app, req.clone()) {
                app.notify(format!("error:{e}"));
            }
            if let Some((id, secs)) = other {
                let app = app.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(secs));
                    let r = update_live(&app, GoLive { id, ..req });
                    eprintln!("test: other window {r:?}");
                });
            }
        }
        if let Ok(w) = std::env::var("STREAMER_APP_AUTOWATCH") {
            // "name;quality", several separated by '|'.
            let mut todo: Vec<(String, Option<String>)> = w
                .split('|')
                .map(|one| one.split_once(';').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((one.to_string(), None)))
                .collect();
            for _ in 0..60 {
                let s = app.session.lock().unwrap().clone();
                if let Some(s) = s {
                    todo.retain(|(name, quality)| {
                        let Some(p) = s.peers().into_iter().find(|p| p.streaming && &p.name == name && p.id != s.id) else { return true };
                        match s.watch(p.id, viewer_config(&app), quality.clone()) {
                            Ok(w) => {
                                test_window_actions(w.viewer.window.clone());
                                // Tests only: STREAMER_APP_TEST_MUTE=keep mutes at +4 s, as the tile's
                                // button does, and leaves it muted.
                                if std::env::var("STREAMER_APP_TEST_MUTE").as_deref() == Ok("keep") {
                                    let (app, id) = (app.clone(), p.id);
                                    std::thread::spawn(move || {
                                        std::thread::sleep(std::time::Duration::from_secs(4));
                                        let r = set_muted(&app, id, true);
                                        eprintln!("test: muted {r:?}");
                                    });
                                // Tests only: STREAMER_APP_TEST_MUTE mutes at +8 s and unmutes at +14 s.
                                } else if std::env::var_os("STREAMER_APP_TEST_MUTE").is_some() {
                                    let w = w.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(std::time::Duration::from_secs(8));
                                        w.viewer.set_muted(true);
                                        eprintln!("test: muted");
                                        std::thread::sleep(std::time::Duration::from_secs(6));
                                        w.viewer.set_muted(false);
                                        eprintln!("test: unmuted");
                                    });
                                }
                            }
                            Err(e) => app.notify(format!("error:{e}")),
                        }
                        false
                    });
                }
                if todo.is_empty() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    });
}

/// Tests only: STREAMER_APP_AUTOWINDOW=1 makes the video window fullscreen and topmost
/// after 3 s, and windowed again after 10 s.
fn test_window_actions(w: Option<media::videoproc::VideoWindow>) {
    let (Some(w), Some(mode)) = (w, std::env::var("STREAMER_APP_AUTOWINDOW").ok()) else { return };
    // "embed": pop out at +6 s, back in at +12 s, fullscreen at +18 s, back at +24 s.
    // "fsloop": from +5 s, fullscreen on and off 30 times at uneven intervals while the main
    // thread keeps placing the video (as the UI does while it lays out), then stays embedded.
    // "popout": out in a window of its own at +2 s, and stays there.
    if mode == "popout" {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            w.set_popped(true);
        });
        return;
    }
    if mode == "fsloop" {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let spam = {
                let (stop, w) = (stop.clone(), w.clone());
                std::thread::spawn(move || {
                    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        if let Some(on_main) = ON_MAIN.get() {
                            let w = w.clone();
                            on_main(Box::new(move || w.place_again()));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(3));
                    }
                })
            };
            for i in 0..30u64 {
                w.toggle_fullscreen();
                std::thread::sleep(std::time::Duration::from_millis(150 + (i * 137) % 700));
            }
            w.set_fullscreen(false);
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = spam.join();
            eprintln!("test: fsloop done");
        });
        return;
    }
    // "embedfs": fullscreen straight from inside the app at +6 s (never popped out before, as a
    // user does), back at +12 s, popped out at +18 s, back in at +24 s.
    if mode == "embedfs" {
        std::thread::spawn(move || {
            let step = |secs| std::thread::sleep(std::time::Duration::from_secs(secs));
            step(6);
            w.set_fullscreen(true);
            step(6);
            w.set_fullscreen(false);
            step(6);
            w.set_popped(true);
            step(6);
            w.set_popped(false);
        });
        return;
    }
    if mode == "embed" {
        std::thread::spawn(move || {
            let step = |secs| std::thread::sleep(std::time::Duration::from_secs(secs));
            step(6);
            w.set_popped(true);
            step(6);
            w.set_popped(false);
            step(6);
            w.set_fullscreen(true);
            step(6);
            w.set_fullscreen(false);
        });
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        w.set_fullscreen(true);
        w.set_topmost(true);
        std::thread::sleep(std::time::Duration::from_secs(7));
        w.set_fullscreen(false);
    });
}

/// The invite link this start was opened with (backseat://join/CODE), if any.
pub fn link_arg() -> Option<String> {
    std::env::args().skip(1).find(|a| a.to_ascii_lowercase().starts_with("backseat://"))
}

/// Start-up shared by both UIs, before the window: one app per user (a second start hands
/// over its link and leaves), the log file, GStreamer, the sampler and test automation.
/// None: another app runs, this one must leave. `on_message`: what a later start sent
/// ("show" or a backseat:// link), called on the listener's thread.
pub fn start(on_message: impl Fn(&Arc<App>, String) + Send + Sync + 'static) -> Option<Arc<App>> {
    // Test runs start several apps on purpose (STREAMER_APP_* variables), so not them.
    let testing = testing();
    // The pipe is claimed before anything else, so of two starts at once exactly one runs.
    let claim = if testing {
        None
    } else {
        match media::instance::claim() {
            Some(c) => Some(c),
            None => {
                // Another start holds the pipe: hand it this one's link and leave. Even if it
                // does not answer in time, leave: a second app would join the room twice.
                // Started with Windows while the app already runs: nothing to show, just leave.
                if std::env::args().skip(1).any(|a| a.eq_ignore_ascii_case("--autostart")) {
                    return None;
                }
                // Started again by the app itself (after a profile import): it is quitting,
                // so wait for its pipe instead of handing it this start.
                let restart = std::env::args().skip(1).any(|a| a == profile::RESTART_ARG);
                let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
                let mut got = None;
                while restart && got.is_none() && std::time::Instant::now() < until {
                    got = media::instance::claim();
                    if got.is_none() {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                }
                if got.is_some() {
                    got
                } else {
                    // Not let go of in 30 s (the app before still quitting): nothing is handed to
                    // it (a "show" brought its hidden window back mid-quit, review round 2); this
                    // start ends, the import waits for the next one.
                    if restart {
                        eprintln!("profile: the app before did not quit in 30 s; the import waits for the next start");
                        return None;
                    }
                    if media::instance::send_to_running(&link_arg().unwrap_or_else(|| "show".into())) {
                        return None;
                    }
                    // The other app may have just quit; then this one runs.
                    Some(media::instance::claim()?)
                }
            }
        }
    };
    let log = media::logfile::start();
    if let Some(p) = &log {
        eprintln!("log file: {}", p.display());
    }
    media::init();
    media::logfile::gst_warnings();
    // After GStreamer: its start-up must not replace our crash filter.
    media::crash::install(log.as_deref(), "backseat");
    // A profile imported before the restart: in place before anything reads the chat key.
    match profile::apply_staged() {
        Some(Ok(another)) => {
            eprintln!("profile: the imported profile is in place");
            if another {
                hidden::forget();
            }
            devices::mark();
        }
        Some(Err(e)) => eprintln!("profile: the import was not taken: {e}"),
        None => {}
    }
    keep_groups();
    let app = Arc::new(App::default());
    dm_direct::set_app(&app);
    // STREAMER_DEBUG_NO_TRAY: closing quits (the spoiled variant for the tray gate).
    app.close_to_tray.store(std::env::var_os("STREAMER_DEBUG_NO_TRAY").is_none(), std::sync::atomic::Ordering::SeqCst);
    *app.link.lock().unwrap() = link_arg();
    if let Some(claim) = claim {
        let a = app.clone();
        media::instance::listen(claim, move |msg| {
            let msg = msg.trim().to_string();
            eprintln!("instance: a later start sent {}", if msg.starts_with("backseat://") { "a link" } else { "show" });
            if msg.starts_with("backseat://") {
                *a.link.lock().unwrap() = Some(msg.clone());
            }
            on_message(&a, msg);
        });
    }
    // Try the encoders once in the background, so the go-live dialog has the answer ready;
    // what links are made of first, as the encoders hold its loading up.
    std::thread::spawn(|| {
        media::load_link_plugins();
        let _ = media::platform::encodable_codecs();
    });
    app.sampler.start();
    devices::start(&app);
    automate(&app);
    Some(app)
}

#[cfg(test)]
mod switch_tests {
    /// STREAMER_TEST_SERVER=ws://127.0.0.1:PORT/ws (a running server): in room A, a join to an
    /// unreachable server fails and A stays the open room, still connected.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER"]
    fn a_failed_join_keeps_the_open_room() {
        let url = std::env::var("STREAMER_TEST_SERVER").expect("STREAMER_TEST_SERVER");
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "keep-a", "Tester", None).expect("join A");
        assert!(super::connect(&app, "ws://127.0.0.1:9/ws", "keep-b", "Tester", None).is_err());
        let s = app.session.lock().unwrap().clone().expect("no open room after the failed join");
        assert_eq!(s.room, "keep-a");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!s.reconnecting(), "room A was closed");
        super::leave_for_good(&app, std::time::Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER: a saved room opened under another name keeps its chat: the saved
    /// place does not join beside it and take the chat over.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER"]
    fn a_saved_room_open_by_another_name_keeps_its_chat() {
        let url = std::env::var("STREAMER_TEST_SERVER").expect("STREAMER_TEST_SERVER");
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "keep-named", "Rob", None).expect("join");
        let s = app.session.lock().unwrap().clone().expect("open room");
        assert!(super::chats::is_of(&s), "no chat to begin with");
        super::keep_rooms(&app, vec![super::KeptRoom { server: url, room: "keep-named".into(), name: "Fin".into(), title: None }]);
        std::thread::sleep(std::time::Duration::from_secs(3));
        assert!(super::chats::is_of(&s), "the saved place took the chat over");
        assert!(app.background.lock().unwrap().is_empty(), "in the room twice");
        super::leave_for_good(&app, std::time::Duration::from_millis(300));
    }
}

#[cfg(test)]
mod voice_room_tests {
    use std::time::Duration;

    /// STREAMER_TEST_SERVER: a room in the background without a voice for a moment. The end of an
    /// earlier rejoin, or of a failed join, does not close it while a newer rejoin or another
    /// join runs there; the end of that one does.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER"]
    fn a_room_whose_voice_is_coming_is_not_closed() {
        let url = std::env::var("STREAMER_TEST_SERVER").expect("STREAMER_TEST_SERVER");
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        let put = |room: &str| {
            super::connect(&app, &url, room, "Tester", None).expect("join");
            let s = app.session.lock().unwrap().take().expect("session");
            let key = app.joined.lock().unwrap().take().expect("place");
            app.background.lock().unwrap().push((key, s.clone()));
            s
        };
        let there = |s: &std::sync::Arc<super::Session>| app.background.lock().unwrap().iter().any(|(_, b)| std::sync::Arc::ptr_eq(b, s));
        let a = put("vroom-n1");
        *app.voice_rejoining.lock().unwrap() = Some((2, a.clone()));
        super::rejoin_over(&app, 1, &a);
        assert!(there(&a), "closed under the newer rejoin");
        assert!(app.voice_rejoining.lock().unwrap().is_some(), "the newer rejoin's mark went");
        super::rejoin_over(&app, 2, &a);
        assert!(!there(&a), "stayed online with nothing to do");
        let b = put("vroom-n2");
        app.voice_joining.lock().unwrap().push(b.clone());
        super::close_if_idle(&app, &b);
        assert!(there(&b), "closed while its voice was being joined");
        app.voice_joining.lock().unwrap().clear();
        super::close_if_idle(&app, &b);
        assert!(!there(&b));
        super::leave_everything(&app, Duration::from_millis(300));
    }

    type Meanwhile = Box<dyn FnOnce() + Send>;
    /// Run once as a join opens the microphone: what the user does meanwhile.
    static MEANWHILE: std::sync::Mutex<Option<Meanwhile>> = std::sync::Mutex::new(None);

    pub(super) fn mic_opens() {
        let f = MEANWHILE.lock().unwrap().take();
        if let Some(f) = f {
            f();
        }
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: the microphone turned off, or on, while a
    /// join opens it stays so (off, it went on sending although everybody was shown "off").
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn the_microphone_switched_while_it_opens_stays_so() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-m", "Tester", None).expect("join");
        let mut sends = vec![];
        for off in [true, false] {
            super::set_mic_muted(&app, !off);
            let a = app.clone();
            *MEANWHILE.lock().unwrap() = Some(Box::new(move || super::set_mic_muted(&a, off)));
            super::join_voice(&app).expect("voice");
            assert!(MEANWHILE.lock().unwrap().is_none(), "nothing happened as the microphone opened");
            let v = super::voice_session(&app).and_then(|s| s.voice()).expect("voice running");
            sends.push((off, v.transmitting()));
            super::leave_voice(&app).recv().unwrap();
        }
        super::leave_everything(&app, Duration::from_millis(300));
        assert_eq!(sends, [(true, false), (false, true)], "(turned off meanwhile, still sends)");
    }

    /// The server's address. Asked to run without what it needs, a test fails instead of
    /// passing with nothing done.
    fn server_and_voice() -> String {
        std::env::var("STREAMER_APP_TEST_VOICE").expect("STREAMER_APP_TEST_VOICE");
        std::env::var("STREAMER_TEST_SERVER").expect("STREAMER_TEST_SERVER")
    }

    /// One voice at a time in this process, as in the app: two at once (the test harness
    /// runs tests in parallel) share the echo probe and the sound output and crashed.
    fn one_voice() -> std::sync::MutexGuard<'static, ()> {
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        ONE.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_for(what: &str, f: impl Fn() -> bool) {
        for _ in 0..100 {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("{what}: not within 10 s");
    }

    /// Something slow with the voice: ending a stream does not wait for it, a leave does, and of
    /// the settings changed meanwhile only the last are applied.
    #[test]
    fn a_slow_voice_holds_up_only_the_voice() {
        use crate::queue::{add, Group};
        let _one = one_voice();
        let app = std::sync::Arc::new(super::App::default());
        let (go, slow) = std::sync::mpsc::channel::<()>();
        add(Group::Voice, move || slow.recv());
        let settings = |threshold| super::VoiceSettings { threshold: Some(threshold), ..Default::default() };
        let first = super::set_voice_settings(&app, settings(-60.0));
        let last = super::set_voice_settings(&app, settings(-40.0));
        let left = super::leave_voice(&app);
        assert!(app.rejoin.lock().unwrap().1, "a join running now is told at once");
        super::end_live_anywhere(&app).recv_timeout(Duration::from_secs(5)).expect("the stream does not wait");
        assert!(first.recv_timeout(Duration::from_secs(5)).is_err(), "replaced by the later settings");
        std::thread::sleep(Duration::from_millis(200));
        assert!(left.try_recv().is_err());
        assert_eq!(app.voice_settings.lock().unwrap().threshold, None);
        drop(go);
        last.recv_timeout(Duration::from_secs(5)).expect("applied");
        left.recv_timeout(Duration::from_secs(5)).expect("left");
        assert_eq!(app.voice_settings.lock().unwrap().threshold, Some(-40.0));
    }

    /// STREAMER_TEST_SERVER: a join and a go-live asked in one room, whose turn comes with another
    /// open, do not happen there; the first room is kept until its join is over.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER"]
    fn what_was_asked_in_one_room_does_not_happen_in_another() {
        use crate::queue::{add, Group};
        let url = std::env::var("STREAMER_TEST_SERVER").expect("STREAMER_TEST_SERVER");
        media::init();
        let _one = one_voice();
        let app = std::sync::Arc::new(super::App::default());
        let (go, slow) = std::sync::mpsc::channel::<()>();
        let (go_too, slow_too) = std::sync::mpsc::channel::<()>();
        add(Group::Voice, move || slow.recv());
        add(Group::Stream, move || slow_too.recv());
        super::connect(&app, &url, "vroom-w1", "Tester", None).expect("join A");
        let a = app.session.lock().unwrap().clone().expect("session");
        let (one, two) = (app.clone(), app.clone());
        let join = std::thread::spawn(move || super::join_voice(&one));
        let live = std::thread::spawn(move || super::go_live(&two, super::GoLive { kind: "monitor".into(), id: 0, audio: "none".into(), audio_pid: None, audio_exclude: vec![], mode: "720p30".into(), kbit: 1000, codec: None }));
        wait_for("both asked", || crate::queue::waiting(&Group::Voice) == 1 && crate::queue::waiting(&Group::Stream) == 1);
        super::connect(&app, &url, "vroom-w2", "Tester", None).expect("join B");
        let b = app.session.lock().unwrap().clone().expect("session");
        assert!(super::room_alive(&app, &a), "closed while its voice was waited for");
        drop((go, go_too));
        assert_eq!(live.join().unwrap(), Err("not in a room".into()));
        // (Without a microphone it fails, and the room closes.)
        let joined = join.join().unwrap();
        assert!(b.voice().is_none(), "joined in the room open now");
        assert_eq!(joined.is_ok(), super::room_alive(&app, &a));
        assert!(app.voice_joining.lock().unwrap().is_empty());
        super::leave_everything(&app, Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: the denoiser's strength changes in
    /// place: the same voice keeps running (no rejoin the others would hear).
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn strength_changes_without_rejoining() {
        let url = server_and_voice();
        let _one = one_voice();
        // The denoiser in the pipeline although the microphone is a test tone.
        std::env::set_var("STREAMER_DEBUG_VOICE_DENOISE_TONE", "1");
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-s", "Tester", None).expect("join");
        super::join_voice(&app).expect("voice");
        let before = super::voice_session(&app).and_then(|s| s.voice()).expect("voice running");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.deepfilter_strength = (st.dsp.deepfilter_strength + 1) % 3;
        super::set_voice_settings(&app, st).recv().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let after = super::voice_session(&app).and_then(|s| s.voice());
        std::env::remove_var("STREAMER_DEBUG_VOICE_DENOISE_TONE");
        assert!(after.is_some_and(|v| std::sync::Arc::ptr_eq(&v, &before)), "the voice was rebuilt for a strength change");
        super::leave_everything(&app, Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: leaving voice while a settings change
    /// rejoins it: the voice does not come back (its microphone would stay open, out of reach).
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn leaving_during_a_rejoin_stays_left() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-l", "Tester", None).expect("join");
        super::join_voice(&app).expect("voice");
        let s = super::voice_session(&app).expect("session");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        super::set_voice_settings(&app, st).recv().unwrap();
        // Leave at once, while the rejoin thread is still starting.
        super::leave_voice(&app).recv().unwrap();
        std::thread::sleep(Duration::from_millis(2000));
        assert!(s.voice().is_none(), "the voice came back after leaving");
        super::leave_everything(&app, Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: leave and join again at once while a
    /// settings change rejoins: the voice joined last stays.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn joining_again_during_a_rejoin_stays_joined() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-j", "Tester", None).expect("join");
        super::join_voice(&app).expect("voice");
        let s = super::voice_session(&app).expect("session");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        // The rejoin opens the microphone slowly: the user leaves and joins meanwhile.
        std::env::set_var("STREAMER_DEBUG_REJOIN_SLOW", "500");
        super::set_voice_settings(&app, st).recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        super::leave_voice(&app).recv().unwrap();
        super::join_voice(&app).expect("voice again");
        std::env::remove_var("STREAMER_DEBUG_REJOIN_SLOW");
        std::thread::sleep(Duration::from_millis(2000));
        assert!(s.voice().is_some(), "the voice joined again was taken down");
        super::leave_everything(&app, Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: switching rooms while a settings change
    /// rejoins the voice keeps the first room in the background with its voice (it was closed: the
    /// voice gone without a word).
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn switching_rooms_during_a_rejoin_keeps_the_voice() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-r1", "Tester", None).expect("join A");
        super::join_voice(&app).expect("voice");
        let a = super::voice_session(&app).expect("session");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        super::set_voice_settings(&app, st).recv().unwrap();
        super::connect(&app, &url, "vroom-r2", "Tester", None).expect("join B");
        wait_for("voice back in A", || a.voice().is_some());
        std::thread::sleep(Duration::from_millis(500));
        assert!(a.voice().is_some(), "the voice of A went away");
        super::leave_everything(&app, Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: a settings change rejoins slowly in room
    /// A, the user switches to B, joins voice there (A closes) and leaves it again (with voice in
    /// B, A's microphone could not open at all): A's rejoin, no longer the owner, does not open a
    /// microphone in the closed room.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn a_rejoin_into_a_closed_room_does_not_open_the_microphone() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-o1", "Tester", None).expect("join A");
        super::join_voice(&app).expect("voice");
        let a = super::voice_session(&app).expect("session");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        std::env::set_var("STREAMER_DEBUG_REJOIN_SLOW", "800");
        super::set_voice_settings(&app, st).recv().unwrap();
        super::connect(&app, &url, "vroom-o2", "Tester", None).expect("join B");
        super::join_voice(&app).expect("voice in B");
        super::leave_voice(&app).recv().unwrap();
        std::thread::sleep(Duration::from_millis(1800));
        std::env::remove_var("STREAMER_DEBUG_REJOIN_SLOW");
        let orphan = a.voice().is_some();
        super::leave_everything(&app, Duration::from_millis(300));
        if orphan {
            a.leave_voice();
        }
        assert!(!orphan, "a microphone was opened in the closed room A");
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: a settings change rejoins slowly in
    /// room A, the user switches to B (A stays in the background for the rejoin) and leaves
    /// voice: A, idle, is closed then instead of staying online.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn a_room_kept_for_a_dropped_rejoin_closes() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-c1", "Tester", None).expect("join A");
        super::join_voice(&app).expect("voice");
        let a = super::voice_session(&app).expect("session");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        std::env::set_var("STREAMER_DEBUG_REJOIN_SLOW", "800");
        super::set_voice_settings(&app, st).recv().unwrap();
        super::connect(&app, &url, "vroom-c2", "Tester", None).expect("join B");
        let kept = app.background.lock().unwrap().iter().any(|(_, b)| std::sync::Arc::ptr_eq(b, &a));
        super::leave_voice(&app).recv().unwrap();
        std::thread::sleep(Duration::from_millis(1800));
        std::env::remove_var("STREAMER_DEBUG_REJOIN_SLOW");
        let still_there = app.background.lock().unwrap().iter().any(|(_, b)| std::sync::Arc::ptr_eq(b, &a));
        super::leave_everything(&app, Duration::from_millis(300));
        assert!(kept, "A was not kept in the background while its voice rejoined");
        assert!(!still_there, "A stayed online in the background with nothing to do");
    }

    /// STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE: two settings changes in a row while
    /// in voice. The second comes while the first rejoins (no voice to rejoin then); the voice
    /// still ends up built with it.
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn quick_second_change_reaches_the_voice() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-q", "Tester", None).expect("join");
        super::join_voice(&app).expect("voice");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        super::set_voice_settings(&app, st.clone()).recv().unwrap();
        st.dsp.echo_cancel = !st.dsp.echo_cancel;
        super::set_voice_settings(&app, st.clone()).recv().unwrap();
        let want = super::rebuild_key(&st.mic, &st.dsp);
        wait_for("the voice built with the second change", || app.voice_built.lock().unwrap().as_ref() == Some(&want));
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(app.voice_built.lock().unwrap().as_ref(), Some(&want), "changed back afterwards");
        super::leave_everything(&app, Duration::from_millis(300));
    }

    /// STREAMER_TEST_SERVER (a running server) and STREAMER_APP_TEST_VOICE (a tone, silent):
    /// in voice in room A, then room B opens (A stays in the background for its voice). A
    /// settings change that joins voice again does it in A, not in B; leaving voice then
    /// closes A (nothing left to do there).
    #[test]
    #[ignore = "needs STREAMER_TEST_SERVER and STREAMER_APP_TEST_VOICE"]
    fn voice_stays_in_its_room() {
        let url = server_and_voice();
        let _one = one_voice();
        media::init();
        let app = std::sync::Arc::new(super::App::default());
        super::connect(&app, &url, "vroom-a", "Tester", None).expect("join A");
        super::join_voice(&app).expect("voice in A");
        super::connect(&app, &url, "vroom-b", "Tester", None).expect("join B");
        let in_bg = |room: &str| app.background.lock().unwrap().iter().any(|(_, s)| s.room == room);
        assert!(in_bg("vroom-a"), "A was not kept in the background for its voice");
        let mut st = app.voice_settings.lock().unwrap().clone();
        st.dsp.auto_gain = !st.dsp.auto_gain;
        super::set_voice_settings(&app, st).recv().unwrap();
        let voice_in = |room: &str| -> bool {
            let open = app.session.lock().unwrap().clone().filter(|s| s.room == room);
            let bg = app.background.lock().unwrap().iter().find(|(_, s)| s.room == room).map(|(_, s)| s.clone());
            open.or(bg).is_some_and(|s| s.voice().is_some())
        };
        wait_for("voice back in A", || voice_in("vroom-a"));
        assert!(!voice_in("vroom-b"), "the voice moved to the open room B");
        super::leave_voice(&app).recv().unwrap();
        assert!(!in_bg("vroom-a"), "A stayed in the background with nothing to do");
        super::leave_everything(&app, Duration::from_millis(300));
    }

}

#[cfg(test)]
mod state_tests {
    use chat::test_folder::Folder;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard};

    /// The state file in a folder of its own, removed at the end. One test at a time: the
    /// folder is named by the environment.
    struct Place(Folder, #[allow(dead_code)] MutexGuard<'static, ()>);

    impl Place {
        fn new(name: &str) -> Self {
            static ONE: Mutex<()> = Mutex::new(());
            let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let dir = Folder::new(&format!("state-{name}"));
            std::env::set_var("STREAMER_APP_TEST_STATE_FILE", "1");
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &*dir);
            Place(dir, one)
        }

        fn file(&self) -> PathBuf {
            self.0.join("state.json")
        }
    }

    /// Opened so that nobody else can read it, as an antivirus does.
    #[cfg(windows)]
    fn hold(p: &std::path::Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt; // windows: a test's own
        std::fs::OpenOptions::new().read(true).share_mode(0).open(p).unwrap()
    }

    const ROOMS: &str = r#"{"rooms":[{"room":"a"}],"settings":{"x":1}}"#;

    fn set(k: &str) {
        super::state_update(|m| {
            m.insert(k.into(), true.into());
        });
        super::state_written();
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_for_a_moment_is_read() {
        let place = Place::new("moment");
        std::fs::write(place.file(), ROOMS).unwrap();
        let held = hold(&place.file());
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            drop(held);
        });
        assert!(super::state_load().contains_key("rooms"));
        t.join().unwrap();
        set("new");
        let saved = std::fs::read_to_string(place.file()).unwrap();
        assert!(saved.contains("rooms") && saved.contains("new"), "{saved}");
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_does_not_read_is_not_written_over() {
        let place = Place::new("held");
        std::fs::write(place.file(), ROOMS).unwrap();
        let held = hold(&place.file());
        assert!(super::state_load().is_empty());
        drop(held);
        set("one");
        set("two");
        assert_eq!(std::fs::read_to_string(place.file()).unwrap(), ROOMS);
        // What was changed holds while the app runs.
        let m = super::state_load();
        assert!(m.contains_key("one") && m.contains_key("two"));
        assert_eq!(super::state_lost(), Some(super::StateLost::NotSaved));
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        // Cut short; not text at all; not an object.
        for (i, bad) in [&ROOMS.as_bytes()[..30], &[0xFF, 0, 0], b"[]"].into_iter().enumerate() {
            let place = Place::new(&format!("damaged{i}"));
            std::fs::write(place.file(), bad).unwrap();
            set("new");
            // Said to the person, also when something was changed before that.
            assert_eq!(super::state_lost(), Some(super::StateLost::Aside("state.json.damaged".into())));
            assert_eq!(std::fs::read(place.0.join("state.json.damaged")).unwrap(), bad);
            assert_eq!(std::fs::read_to_string(place.file()).unwrap(), r#"{"new":true}"#);
        }
    }

    #[test]
    fn a_second_damage_does_not_take_the_first_copy() {
        let place = Place::new("damaged-twice");
        for bad in [&ROOMS[..30], ""] {
            std::fs::write(place.file(), bad).unwrap();
            // Two starts, the first of which wrote nothing.
            for _ in 0..2 {
                *super::STATE_CACHE.lock().unwrap() = None;
                super::state_load();
            }
            set("new");
        }
        let kept = |name| std::fs::read_to_string(place.0.join(name)).ok();
        assert_eq!(kept("state.json.damaged").as_deref(), Some(&ROOMS[..30]));
        assert_eq!(kept("state.json.damaged2").as_deref(), Some(""));
        assert_eq!(kept("state.json.damaged3"), None);
    }

    #[test]
    fn a_missing_file_is_a_new_one() {
        let place = Place::new("missing");
        set("new");
        assert_eq!(std::fs::read_to_string(place.file()).unwrap(), r#"{"new":true}"#);
        assert!(!place.0.join("state.json.damaged").exists());
        assert_eq!(super::state_lost(), None, "nothing was lost");
    }

    /// Two threads change the state file at once (the UI a setting, a room's thread the rooms
    /// left): nothing of either is lost.
    #[test]
    fn changes_at_once_are_all_kept() {
        let place = Place::new("at-once");
        let threads: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    for i in 0..25 {
                        super::state_update(|m| {
                            m.insert(format!("{t}-{i}"), true.into());
                        });
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        super::state_written();
        let m: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&std::fs::read(place.file()).unwrap()).unwrap();
        assert_eq!(m, super::state_load());
        let lost: Vec<String> = (0..4).flat_map(|t| (0..25).map(move |i| format!("{t}-{i}"))).filter(|k| !m.contains_key(k)).collect();
        assert!(lost.is_empty(), "lost: {lost:?}");
    }

    /// A slow disk: who changes a setting does not wait for it, and sees the change at once.
    /// Of many changes meanwhile only the last state is written.
    #[test]
    fn a_change_does_not_wait_for_the_disk() {
        use crate::queue::{add, waiting, Group};
        let place = Place::new("slow");
        set("old");
        let (disk, slow) = std::sync::mpsc::channel::<()>();
        let (began, begun) = std::sync::mpsc::channel();
        add(Group::Settings, move || {
            let _ = began.send(());
            let _ = slow.recv();
        });
        begun.recv().unwrap();
        for i in 0..50 {
            super::state_update(|m| {
                m.insert("threshold".into(), i.into());
            });
        }
        assert_eq!(super::state_load()["threshold"], 49);
        assert_eq!(std::fs::read_to_string(place.file()).unwrap(), r#"{"old":true}"#);
        assert_eq!(waiting(&Group::Settings), 1);
        drop(disk);
        super::state_written();
        assert_eq!(std::fs::read_to_string(place.file()).unwrap(), r#"{"old":true,"threshold":49}"#);
        assert!(!place.0.join("state.json.tmp").exists());
    }
}
