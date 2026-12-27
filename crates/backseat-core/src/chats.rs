//! The room chat in the app: one chat engine per room (over that session's chat links), all
//! writing to one store, what is unread, and link previews (made here, by the sender: the
//! others never fetch from the site). The UI reads it through the `chat_*` functions and
//! redraws when `chat_gen` changes. Where: %LOCALAPPDATA%\Backseat\chat.db and chat.key (this
//! install's key), or the folder in STREAMER_CHAT_DIR (tests: each app its own); a test run without
//! it uses its state file's folder (`media::paths::chat`), never the real one.

use crate::queue;
use chat::{Embed, Engine, Event, Identity};
use media::session::Session;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Bumped on every change the UI shows (a message, a delivery, someone proving who they are).
static GEN: AtomicU64 = AtomicU64::new(0);
/// Bumped by a file's progress only (an upload's or download's bytes): the chat on screen
/// then reads its files' states again, not all its messages (each piece of a transfer reread
/// up to 300 messages on the window's thread, review 2026-12-01).
static FILE_GEN: AtomicU64 = AtomicU64::new(0);

pub fn chat_file_gen() -> u64 {
    FILE_GEN.load(Ordering::SeqCst)
}
/// The app's window is in front (set by the app): a message in the chat on screen then makes
/// no sound.
static FOCUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Notification sounds on (the settings' "sounds").
static SOUNDS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// When the last message sound played (one at most every 2 s).
static LAST_DING: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

pub fn set_focused(on: bool) {
    if !FOCUSED.swap(on, Ordering::Relaxed) && on {
        read_viewed();
    }
}

pub fn set_sounds(on: bool) {
    SOUNDS.store(on, Ordering::Relaxed);
}

/// Whether messages have a sound (`VoiceSettings::message_sounds`).
pub(crate) fn sounds() -> bool {
    SOUNDS.load(Ordering::Relaxed)
}

/// Where the messages of the chat on screen are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    /// In its history: what comes is read by that.
    #[default]
    History,
    /// The history is closed, and new ones show for a while over the stream watched: seen as they
    /// come, not read.
    OverStream,
    /// Nowhere (our own stream's page, another tab of a narrow window).
    Nowhere,
}

struct RoomChat {
    session: Weak<Session>,
    engine: Arc<Engine>,
}

#[derive(Default)]
struct State {
    /// By room code.
    rooms: HashMap<String, RoomChat>,
    /// Unread messages by chat, as the store has them (`recount`).
    unread: HashMap<String, u32>,
    /// The chat on screen (its new messages are read at once).
    viewing: Option<(String, String)>,
    /// Where its messages are.
    shown: Shown,
    /// The last name seen for each key.
    names: HashMap<String, String>,
    /// Our uploads: by file, each member's (bytes sent, size).
    uploads: HashMap<String, HashMap<u64, (u64, u64)>>,
    /// File limits now (bytes a second: all uploads together, each download; 0: none).
    caps: (u64, u64),
    /// The direct connection's pair (`chat::pair_id` of both keys), once the other proved
    /// their key; None before and outside a direct connection.
    direct_pair: Option<String>,
    /// Files come here since the start: what is inside them (`chat::files::assess`).
    assessed: HashMap<String, chat::files::Assessment>,
    /// Members whose post-quantum key changed during this run (`Event::KeyChanged`).
    key_changed: std::collections::HashSet<String>,
    /// Members proven with another key than the one known for their name in that room, or with
    /// another name than the room shows: their chat, files and media wait for the user's
    /// "Trust" (round 6 of the review).
    held: Vec<Held>,
    /// Members whose link was held by someone in between during this run (`Event::InBetween`).
    in_between: std::collections::HashSet<String>,
    /// The people whose security code the user compared (as the store has them).
    verified: std::collections::HashSet<String>,
}

/// How safe a file from someone else looks: by what is inside, when it came since the start;
/// else by its name only.
pub fn file_assessment(file_id: &str, name: &str) -> chat::files::Assessment {
    let seen = state().lock().unwrap().assessed.get(file_id).copied().unwrap_or_default();
    chat::files::Assessment { dangerous: seen.dangerous || chat::files::dangerous_name(name), mismatch: seen.mismatch }
}

/// The pair of the direct connection now: the same for both sides and for every connection
/// of the same two installs. None until the other side has proved its key (a few seconds).
pub fn direct_pair() -> Option<String> {
    state().lock().unwrap().direct_pair.clone()
}

/// The direct connection ended: no pair until the next one proves its other side.
pub(crate) fn clear_direct_pair() {
    state().lock().unwrap().direct_pair = None;
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn identity() -> Option<&'static Identity> {
    static ID: OnceLock<Identity> = OnceLock::new();
    static TURN: Mutex<()> = Mutex::new(());
    once_made(&ID, &TURN, || {
        let p = crate::paths::chat()?.join("chat.key");
        chat::ui_thread::disk("the chat's key");
        Identity::load_or_create(&p).inspect_err(|e| say_new(format!("chat: no key: {e}"))).ok()
    })
}

/// Logs why the chat's files cannot be had: once per reason, not at every try (a broken file
/// logged a line every 5 s for as long as the app ran).
fn say_new(why: String) {
    static SAID: Mutex<Option<String>> = Mutex::new(None);
    if let Some(why) = news(&mut SAID.lock().unwrap_or_else(|e| e.into_inner()), why) {
        eprintln!("{why}");
    }
}

/// `why` when it is not what was said last.
fn news(said: &mut Option<String>, why: String) -> Option<String> {
    if said.as_ref() == Some(&why) {
        return None;
    }
    *said = Some(why.clone());
    Some(why)
}

/// What `cell` keeps, made by `make` (one at a time) until it is there: a failure is not kept.
/// A key file locked for a moment at the start left the whole run without chat and voice.
fn once_made<T>(cell: &'static OnceLock<T>, turn: &Mutex<()>, make: impl FnOnce() -> Option<T>) -> Option<&'static T> {
    if cell.get().is_none() {
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        if cell.get().is_none() {
            let _ = cell.set(make()?);
        }
    }
    cell.get()
}

/// This install's chat key (hex), if there is one.
pub fn my_key() -> Option<String> {
    identity().map(|i| i.public())
}

/// Starts the chat of a room session (its links and an engine on them), as `name`. Without its
/// files (another program holds them) it is tried again for as long as the room is there: no
/// chat means no voice and no streams either.
pub fn attach(s: &Arc<Session>, name: &str) {
    attach_while(s, name, || true)
}

/// `attach`, only while `wanted`: it is asked in the same step the room's chat becomes this
/// session's (a room has one, its last session's). Not wanted: the links stop, nothing else.
pub fn attach_while(s: &Arc<Session>, name: &str, wanted: impl Fn() -> bool + Send + 'static) {
    if start(s, name, std::time::Duration::ZERO, &wanted) || crate::paths::chat().is_none() {
        return;
    }
    eprintln!("chat: its files cannot be had now; trying again");
    let (s, name) = (Arc::downgrade(s), name.to_string());
    // Tests only: a start tried again takes that much longer at its end (the room left meanwhile).
    let slow = std::env::var("STREAMER_DEBUG_CHAT_SLOW_RETRY").ok().and_then(|v| v.parse().ok()).map_or(std::time::Duration::ZERO, std::time::Duration::from_millis);
    std::thread::spawn(move || {
        for n in 1u64.. {
            std::thread::sleep(std::time::Duration::from_millis((250 * n).min(5000)));
            let Some(s) = s.upgrade() else { return };
            if s.left() {
                return;
            }
            if start(&s, &name, slow, &wanted) {
                eprintln!("chat: started at try {}", n + 1);
                return;
            }
        }
    });
}

/// Whether the chat of the room of `s` is this session's.
#[cfg(test)]
pub fn is_of(s: &Arc<Session>) -> bool {
    state().lock().unwrap().rooms.get(&s.room).is_some_and(|r| std::ptr::eq(r.session.as_ptr(), Arc::as_ptr(s)))
}

/// False: the key or the store cannot be had now.
fn start(s: &Arc<Session>, name: &str, slow: std::time::Duration, wanted: &dyn Fn() -> bool) -> bool {
    let (Some(id), Some(dir)) = (identity(), crate::paths::chat()) else { return false };
    let store = match chat::SqliteStore::open(&dir.join("chat.db")) {
        Ok(s) => s,
        Err(e) => {
            say_new(format!("chat: cannot open the store: {e}"));
            return false;
        }
    };
    let Some(links) = s.start_chat(media::config::IceConfig::default()) else { return true };
    let room = s.room.clone();
    // A direct connection has no room: its chat is the private one with the other person
    // (kept by both keys, so it is there again with the same person next time). Its own
    // "room" chat is one of its own, never shown.
    let room_conv = if s.direct { chat::room_conv(&format!("direct-{}", chat::model::random_id())) } else { chat::room_conv(&room) };
    let weak_links = Arc::downgrade(&links);
    let links_for_events = Arc::downgrade(&links);
    let my = id.public();
    let ev_room = room.clone();
    let direct = s.direct;
    let session = Arc::downgrade(s);
    let engine = Arc::new_cyclic(|weak: &Weak<Engine>| {
        let (weak, admits) = (weak.clone(), weak.clone());
        Engine::new(
        id.clone(),
        name,
        room_conv,
        Box::new(store),
        move |to, f| {
            if let Some(l) = weak_links.upgrade() {
                l.send_text(to, f);
            }
        },
        move |e| {
            // The links hear who proved themselves on them (their media may go), and who did
            // not hold (someone in between: made anew).
            if let Some(l) = links_for_events.upgrade() {
                match &e {
                    Event::Peer { peer, key, name, trusted, uninvited } => {
                        // The link this proof came on: what follows is that link's only (one
                        // made anew meanwhile proved nothing: round 11 of the review). None
                        // (not a link's frame): nothing goes.
                        let on = media::chat::current_link();
                        // The name the room shows for it (the server's) reads as the one it proved
                        // itself with: else a server could show anyone as "Bob" (round 7 of the
                        // review). (Not on a direct connection: its other side is named by its
                        // invite.) A link from an id the room does not list yet waits for it (3 s
                        // at most; not listed then: held, as another name: round 9 of the review).
                        // One listed later is let in then (`relist`).
                        let listed = || listed_name(&session, *peer);
                        let shown = if direct {
                            None
                        } else {
                            let t = std::time::Instant::now();
                            loop {
                                match listed() {
                                    Some(n) => break Some(n),
                                    None if t.elapsed() < std::time::Duration::from_secs(3) => std::thread::sleep(std::time::Duration::from_millis(100)),
                                    // Never a name anyone has (one called "?" matched it: round 13).
                                    None => break None,
                                }
                            }
                        };
                        let unlisted = !direct && shown.is_none();
                        let other = if unlisted { Some("?".to_string()) } else { shown.and_then(|n| other_name(n, name)) };
                        if *trusted && other.is_none() {
                            match &on {
                                Some(on) => {
                                    l.proven_on(*peer, on);
                                    if let Some(e) = admits.upgrade() {
                                        e.admit(*peer, key, name);
                                    }
                                }
                                None => eprintln!("chat: {peer} proved itself off its link; nothing goes"),
                            }
                        } else {
                            // Another key than the ones known for that name here, or another
                            // name: its chat, files and media wait for the user's
                            // "Trust" (`trust_held`).
                            if let Some(n) = &other {
                                eprintln!("chat: {peer} proved itself as another name than the room shows ({}); its chat, files and media wait for the user", crate::api::loggable(n));
                            }
                            let mut st = state().lock().unwrap();
                            // Not when its link went while its name was waited for: `PeerGone`
                            // came already and nothing would take it off the bar again. (One that
                            // goes from here on is taken off by it: the link is marked dead first.)
                            if on.as_ref().is_none_or(|on| on.alive()) {
                                st.held.retain(|h| !(h.room == ev_room && h.peer == *peer));
                                st.held.push(Held { room: ev_room.clone(), peer: *peer, key: key.clone(), name: name.clone(), shown: other, unlisted, trusted: *trusted, uninvited: *uninvited, on, links: Arc::downgrade(&l), session: session.clone() });
                            }
                            drop(st);
                            // It showed the secret while its name was waited for above.
                            if let Some(e) = admits.upgrade().filter(|e| *uninvited && !e.uninvited(*peer)) {
                                invited(&e, *peer, key);
                            }
                            bump();
                        }
                    }
                    Event::Invited { peer, key, .. } => {
                        if let Some(e) = admits.upgrade() {
                            invited(&e, *peer, key);
                        }
                    }
                    Event::PeerGone { peer } => {
                        // Of this engine only: the one before it in the room may end late.
                        state().lock().unwrap().held.retain(|h| !(h.room == ev_room && h.peer == *peer && Weak::ptr_eq(&h.links, &links_for_events)));
                    }
                    Event::InBetween { peer, .. } => l.in_between(*peer),
                    Event::TooOld { peer } => l.too_old(*peer),
                    _ => {}
                }
            }
            on_event(&ev_room, &my, direct, &weak, e)
        },
    )
    });
    // Link proofs name their link (both DTLS certificates: rounds 2-3 of the 0.5 review), and
    // its media waits for that proof (round 4, the user's call).
    let wl = Arc::downgrade(&links);
    engine.set_binding(move |peer| wl.upgrade().and_then(|l| l.binding(peer)));
    links.require_proof();
    // Chat and files too go only to those let in above, or by the user (`trust_held`).
    engine.admit_by_app();
    let w = Arc::downgrade(&engine);
    links.on_link(move |peer, open| {
        if let Some(e) = w.upgrade() {
            if open {
                e.link_open(peer)
            } else {
                e.link_closed(peer)
            }
        }
    });
    let w = Arc::downgrade(&engine);
    links.on_text(move |peer, t| {
        if let Some(e) = w.upgrade() {
            e.on_frame(peer, &t);
        }
    });
    let w = Arc::downgrade(&engine);
    links.on_data(move |peer, d| {
        if let Some(e) = w.upgrade() {
            e.on_data(peer, &d);
        }
    });
    crate::push::attach(&engine);
    engine.set_here(crate::idle::at_hand());
    engine.attach_files(Arc::new(FileLink(Arc::downgrade(&links))), downloads(&room));
    let compared = engine.verified();
    let caps = state().lock().unwrap().caps;
    engine.set_file_caps(caps.0, caps.1);
    std::thread::sleep(slow);
    // The old engine (a room joined again) is dropped after the lock: closing its store
    // and readers is not done while the UI waits on the chat state.
    let signer = Arc::downgrade(&engine);
    let old = {
        let mut st = state().lock().unwrap();
        // Left while this ran (a start tried again): the room may be joined anew already, and its
        // chat is that one's. Its links stop here: the leave may have come before them.
        if s.left() || !wanted() {
            drop(st);
            links.stop();
            return true;
        }
        // A new direct connection: no pair until its other side proves its key.
        if s.direct {
            st.direct_pair = None;
        }
        st.verified.extend(compared);
        st.rooms.insert(room, RoomChat { session: Arc::downgrade(s), engine: engine.clone() })
    };
    // Its downloads go on in the new one: on a thread of their own, a big part is hashed again
    // for seconds. (The thread not started: the old engine goes, and they are asked for by hand.)
    if let Some(old) = old {
        let _ = std::thread::Builder::new().name("chat-take-downloads".into()).spawn(move || engine.take_downloads(&old.engine));
    }
    // Who we are, told through the server before any link: our two devices are one row at once
    // (`devices::keys`). In the devices' own room, and on a direct connection, nobody needs it.
    if !s.direct && !crate::devices::is_ours(&s.room) {
        let me = s.id;
        s.sign_members(move |to| signer.upgrade().map(|e| e.sign_member(me, to)));
    }
    start_ticker();
    // What was not read before the start is not read still.
    recount();
    GEN.fetch_add(1, Ordering::SeqCst);
    true
}

/// A room's links as what carries file pieces.
struct FileLink(Weak<media::chat::ChatLinks>);

impl chat::DataLink for FileLink {
    fn send_data(&self, peer: u64, data: Vec<u8>) -> bool {
        self.0.upgrade().is_some_and(|l| l.send_data(peer, data))
    }
    fn buffered(&self, peer: u64) -> Option<u64> {
        self.0.upgrade()?.buffered(peer)
    }
    fn max_file(&self, peer: u64) -> Option<u64> {
        self.0.upgrade()?.relay_limits(peer).map(|a| a.max_file)
    }
    fn chat(&self, peer: u64) -> bool {
        self.0.upgrade().and_then(|l| l.relay_limits(peer)).is_none_or(|a| a.chat)
    }
}

/// Where a room's downloads go: a folder of its own under `paths::downloads`.
pub fn downloads(room: &str) -> std::path::PathBuf {
    media::paths::downloads().join(chat::files::safe_name(room))
}

/// Chats with something new, for our other devices (`tell_devices`, with the next tick).
/// True: some of it is ours, from another device maybe, and the others may have no link with it.
static NEW_IN: Mutex<std::collections::BTreeMap<String, bool>> = Mutex::new(std::collections::BTreeMap::new());

fn engines() -> Vec<Arc<Engine>> {
    state().lock().unwrap().rooms.values().map(|r| r.engine.clone()).collect()
}

/// Our other devices are told that chat `conv` has something new here.
fn tell_devices(conv: &str) {
    engines().iter().for_each(|e| e.tell_devices(conv));
}

/// Since when this device is in voice or watching, for our other ones (`devices`).
pub(crate) fn set_busy(since: Option<i64>, now: bool) {
    engines().iter().for_each(|e| e.set_busy(since, now));
}

/// The members of `room` it does not show (`hidden`), and all it has.
pub(crate) fn set_hidden(room: &str, ids: std::collections::HashSet<u64>, listed: &std::collections::HashSet<u64>) {
    // (The lists of who is online are read again only then.)
    if engine(room).is_some_and(|(e, _)| e.set_hidden(ids, listed)) {
        bump();
    }
}

/// Where we are hidden, for our other devices.
pub(crate) fn set_hidden_rooms(rooms: &[chat::HiddenRoom]) {
    engines().iter().for_each(|e| e.set_hidden_rooms(rooms));
}

/// Who waits in which room of ours until we are shown (`hidden::waiting`): what is written to
/// them, or to the room, is kept for them.
pub(crate) fn set_waiting(rooms: &[(String, Vec<String>)]) {
    let mut convs: std::collections::HashSet<String> = rooms.iter().map(|(room, _)| chat::room_conv(room)).collect();
    if let (false, Some(me)) = (rooms.is_empty(), my_key()) {
        // By the name they are known under: they proved no key to us now.
        let st = state().lock().unwrap();
        convs.extend(st.names.iter().filter(|(_, name)| rooms.iter().any(|(_, w)| w.contains(name))).map(|(key, _)| chat::dm_conv(&me, key)));
    }
    engines().iter().for_each(|e| e.set_waiting(convs.clone()));
}

/// Whether what is written to `conv` is kept for someone who may not know of us now.
pub fn chat_waits(conv: &str) -> bool {
    engines().first().is_some_and(|e| e.waits(conv))
}

/// Whether the person with `key` is in `room` without being shown there.
pub fn is_hidden(room: &str, key: &str) -> bool {
    engine(room).is_some_and(|(e, _)| e.is_hidden(key))
}

/// The members of `room` with our key that we have a link with now: our other devices.
pub(crate) fn our_devices(room: &str) -> Vec<u64> {
    engine(room).map(|(e, _)| e.devices()).unwrap_or_default()
}

/// The room where the devices with our key meet.
pub(crate) fn devices_room() -> Option<String> {
    let key = std::fs::read_to_string(crate::paths::chat()?.join("chat.key")).ok()?;
    Some(chat::handover::devices_room(&key))
}

/// The members of `room` who proved who they are, each one's key.
pub(crate) fn keys_in(room: &str) -> HashMap<u64, String> {
    engine(room).map(|(e, _)| e.proven().into_iter().map(|(id, k, _)| (id, k)).collect()).unwrap_or_default()
}

/// The members of `room` held for the user (`trust_held`): their link says more of them than
/// what they signed.
pub(crate) fn held_in(room: &str) -> Vec<u64> {
    state().lock().unwrap().held.iter().filter(|h| h.room == room).map(|h| h.peer).collect()
}

/// Whose each signature (id, name, signature) to us as `me` is (`Engine::signed_member`); None
/// while the room has no chat yet.
pub(crate) fn signed_in(room: &str, me: u64, said: Vec<crate::devices::Signed>) -> Option<Vec<(crate::devices::Signed, Option<String>)>> {
    let (e, _) = engine(room)?;
    Some(said.into_iter().map(|s| (s.clone(), e.signed_member(s.id, me, &s.name, &s.sig))).collect())
}

/// Prunes and resyncs every engine now and then.
fn start_ticker() {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::Builder::new()
        .name("chat-tick".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            crate::dm_direct::prune();
            recheck_unlisted();
            // Come while the chat was on screen with nobody there: read once they are back.
            read_viewed();
            let here = crate::idle::at_hand();
            // Taken out first: in the `for` itself the lock would be held through the loop.
            let new = std::mem::take(&mut *NEW_IN.lock().unwrap());
            for (conv, ours) in new {
                tell_devices(&conv);
                if ours {
                    engines().iter().for_each(|e| e.pass_on(&conv));
                }
            }
            for e in engines() {
                e.set_here(here);
                e.tick();
            }
        })
        .ok();
}

/// A file that comes by itself as a picture: by its name, not the type its sender wrote.
fn auto_picture(f: &chat::FileRef) -> bool {
    chat::files::mime_of(&chat::files::safe_name(&f.name)).starts_with("image/")
}

/// Pictures to fetch by themselves, asked for on one thread (a thread per message, review
/// 2026-12-02). A download only asks; how many come at once is the owner's (`chat::files`:
/// past its bound it says "busy" and they are asked again). Waiting for each here held every
/// room's pictures behind an owner away or slow. At most 200 wait; more come on a click.
fn auto_download(engine: Weak<Engine>, file_id: String, author: String) {
    type Job = (Weak<Engine>, String, String);
    static QUEUE: std::sync::OnceLock<std::sync::mpsc::SyncSender<Job>> = std::sync::OnceLock::new();
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Job>(200);
        let _ = std::thread::Builder::new().name("chat-auto-pictures".into()).spawn(move || {
            for (w, id, author) in rx {
                let Some(e) = w.upgrade() else { continue };
                // Only the author's own file: an id first said by someone else is theirs, never
                // this message's (round 2 of the 0.5 review).
                if e.file_owner(&id).as_deref() != Some(author.as_str()) {
                    eprintln!("chat: a picture's id is another member's file; not downloaded");
                    continue;
                }
                if let Err(err) = e.download(&id) {
                    eprintln!("chat: picture not downloaded: {err}");
                }
            }
        });
        tx
    });
    if tx.try_send((engine, file_id, author)).is_err() {
        eprintln!("chat: too many pictures waiting; this one comes on a click");
    }
}

/// Whether the member with `key` came with a new security (post-quantum) key during this run.
pub fn key_changed(key: &str) -> bool {
    state().lock().unwrap().key_changed.contains(key)
}

/// A member proven with a key other than the one known for its name (`State::held`).
struct Held {
    room: String,
    peer: u64,
    key: String,
    name: String,
    /// The name the room shows for it when not the one it proved itself with.
    shown: Option<String>,
    /// The room did not list it yet (`shown` is "?").
    unlisted: bool,
    /// Its key is the one known for its name (or the first seen).
    trusted: bool,
    /// Not trusted as someone new who came without the room's invite (`Event::Peer`).
    uninvited: bool,
    /// The link it proved itself on: trusted, only that one's media goes.
    on: Option<media::chat::LinkToken>,
    links: Weak<media::chat::ChatLinks>,
    session: Weak<Session>,
}

/// The name the room shows for the member with id `peer` (None: not listed).
fn listed_name(session: &Weak<Session>, peer: u64) -> Option<String> {
    let p = session.upgrade()?.peers().into_iter().find(|x| x.id == peer)?;
    Some(chat::files::shown_name(&p.name).chars().take(protocol::MAX_NAME_LEN).collect())
}

/// `shown`, when it does not read as `proved`, the name a member proved itself with.
fn other_name(shown: String, proved: &str) -> Option<String> {
    Some(shown).filter(|n| chat::files::name_key(n) != chat::files::name_key(proved))
}

/// Those held as not listed whom the room lists by now (`listed`: the name it shows): one with
/// the known key and the name it proved is taken off `held` and returned, to be let in; the
/// others wait on for the user, with the name the room shows.
fn relist(held: &mut Vec<Held>, listed: impl Fn(&Held) -> Option<String>) -> Vec<Held> {
    let mut good = vec![];
    for mut h in std::mem::take(held) {
        if h.unlisted {
            if let Some(n) = listed(&h) {
                h.unlisted = false;
                h.shown = other_name(n, &h.name);
                if h.trusted && h.shown.is_none() {
                    good.push(h);
                    continue;
                }
            }
        }
        held.push(h);
    }
    good
}

/// A slow server listed a member only after its proof was waited for: checked again (`relist`),
/// or a known friend's chat, files and media waited for a "Trust" nobody should have to press.
fn recheck_unlisted() {
    let waiting: Vec<(String, u64, Weak<Session>)> = state().lock().unwrap().held.iter().filter(|h| h.unlisted).map(|h| (h.room.clone(), h.peer, h.session.clone())).collect();
    if waiting.is_empty() {
        return;
    }
    // Looked up out of the chat's lock.
    let names: HashMap<(String, u64), String> = waiting.into_iter().filter_map(|(room, peer, s)| Some(((room, peer), listed_name(&s, peer)?))).collect();
    if names.is_empty() {
        return;
    }
    let good = relist(&mut state().lock().unwrap().held, |h| names.get(&(h.room.clone(), h.peer)).cloned());
    for h in good {
        eprintln!("chat: {} is listed now, with the name it proved", h.peer);
        let_in(&h);
    }
    bump();
}

/// The chat, files and media of a member held until now go.
fn let_in(h: &Held) {
    if let Some((e, _)) = engine(&h.room) {
        e.admit(h.peer, &h.key, &h.name);
    }
    media_goes(h);
}

/// The files and media of a member just admitted (`let_in`) go.
fn media_goes(h: &Held) {
    if let Some(l) = h.links.upgrade() {
        if let Some(on) = &h.on {
            l.proven_on(h.peer, on);
        }
    }
    // Its voice offer while held was not taken: started over.
    if let Some(s) = h.session.upgrade() {
        s.restart_voice_with(h.peer);
    }
}

/// The member held in the room of `e` as one who came without the invite has shown the room's secret since:
/// let in, unless something else holds it too (the name the room shows).
/// (`e`: this very engine, which may not be listed yet, or no more.)
fn invited(e: &Engine, peer: u64, key: &str) {
    let good = {
        let mut st = state().lock().unwrap();
        came_invited(&mut st.held, |h| chat::room_conv(&h.room) == e.room() && h.peer == peer && h.key == key)
    };
    if let Some(h) = good {
        e.admit(h.peer, &h.key, &h.name);
        media_goes(&h);
    }
    bump();
}

/// The one of `held` that `is` says waits no more for an invite: taken off and returned, to be let
/// in, unless the room shows another name for it. Then it waits on for the user, for that alone.
fn came_invited(held: &mut Vec<Held>, is: impl Fn(&Held) -> bool) -> Option<Held> {
    let i = held.iter().position(|h| h.uninvited && is(h))?;
    let h = &mut held[i];
    (h.trusted, h.uninvited) = (true, false);
    h.shown.is_none().then(|| held.remove(i))
}

/// Members whose key is not the one known for their name, or who came without the room's invite.
/// Their chat, files, voice and stream wait for `trust_held`.
/// Not those who are not shown (`hidden`): asked about once they are.
pub fn held_keys() -> Vec<HeldKey> {
    let all: Vec<HeldKey> = state().lock().unwrap().held.iter().map(|h| HeldKey { room: h.room.clone(), peer: h.peer, key: h.key.clone(), name: h.name.clone(), shown: h.shown.clone(), uninvited: h.uninvited }).collect();
    all.into_iter().filter(|h| !engine(&h.room).is_some_and(|(e, _)| e.hides(h.peer))).collect()
}

/// A member held (`held_keys`): its room, key, the name it proved itself with and, when the
/// room shows another, that one.
pub struct HeldKey {
    pub room: String,
    pub peer: u64,
    pub key: String,
    pub name: String,
    pub shown: Option<String>,
    pub uninvited: bool,
}

/// The user trusts the new key of the member held in `room` with `key`: kept for its name, its
/// chat, files and media go. Off the UI's thread (it writes the store).
pub fn trust_held(room: &str, peer: u64, key: &str) {
    let h = {
        let mut st = state().lock().unwrap();
        let i = st.held.iter().position(|h| h.room == room && h.peer == peer && h.key == key);
        i.map(|i| st.held.remove(i))
    };
    let Some(h) = h else { return };
    if let Some((e, _)) = engine(room) {
        // Its key for the name it proved itself with. Another name the room shows is not
        // kept for it: trusted for now only (else a click made anyone that name: round 8).
        if h.shown.is_none() {
            e.trust(&h.name, &h.key);
            let name = e.person_name(&h.name, &h.key);
            state().lock().unwrap().names.insert(h.key.clone(), name);
        }
    }
    let_in(&h);
    eprintln!("chat: the user trusted a member's new key ({})", crate::api::loggable(&h.name));
    bump();
}

/// The chat's store, for what needs no engine (a room not open now).
fn store() -> Result<chat::SqliteStore, String> {
    chat::ui_thread::disk("the chat's store");
    chat::SqliteStore::open(&crate::paths::chat().ok_or("no folder for the chat")?.join("chat.db"))
}

/// The secret for an invite to `room` (`Engine::invite_secret`), made now if it has none yet.
/// Off the UI's thread (it writes the store).
pub fn invite_secret(room: &str) -> Option<String> {
    if let Some((e, _)) = engine(room) {
        return e.invite_secret();
    }
    let conv = chat::room_conv(room);
    store().and_then(|mut s| Ok(chat::secret::or_new(&mut s, &conv)?.into_iter().next())).unwrap_or_else(|e| {
        eprintln!("chat: no secret for an invite: {e}");
        None
    })
}

/// The secret `room` has here for another device of ours, if we are sure of one. Off the UI's thread.
pub(crate) fn room_secret(room: &str) -> Option<String> {
    store().and_then(|s| chat::ChatStore::sure_secrets(&s, &chat::room_conv(room))).ok()?.into_iter().next()
}

/// The invite `room` is joined by (or made with) has `secret`: said before the join, so that the
/// first ones met there are known by it (`Engine::came_with_secret`). Off the UI's thread.
pub fn came_with_secret(room: &str, secret: &str) {
    let done = match engine(room) {
        Some((e, _)) => return e.came_with_secret(secret),
        None => store().and_then(|mut s| chat::secret::first(&mut s, &chat::room_conv(room), secret)),
    };
    if let Err(e) = done {
        eprintln!("chat: cannot keep an invite's secret: {e}");
    }
}

/// Our security code with the person whose key is `key`: 60 digits, the same on their screen.
pub fn security_code(key: &str) -> Option<String> {
    identity()?.security_code(key)
}

/// The user compared the security code with the person whose key is `key`.
pub fn verified(key: &str) -> bool {
    state().lock().unwrap().verified.contains(key)
}

/// Shown at once; kept off the UI's thread. Where the person waits to be let in (`held_keys`),
/// nothing is left to wait for once compared.
pub fn set_verified(key: &str, on: bool) {
    let mut st = state().lock().unwrap();
    if on {
        st.verified.insert(key.into());
    } else {
        st.verified.remove(key);
    }
    let held: Vec<(String, u64)> = st.held.iter().filter(|h| on && h.key == key).map(|h| (h.room.clone(), h.peer)).collect();
    drop(st);
    let key = key.to_string();
    crate::queue::add(crate::queue::Group::Compared, move || {
        if let Err(e) = store().and_then(|mut s| chat::ChatStore::set_verified(&mut s, &key, on)) {
            eprintln!("chat: cannot keep a compared key: {e}");
        }
        held.iter().for_each(|(room, peer)| trust_held(room, *peer, &key));
    });
}

/// Whether someone was in between on a link with the member with `key` during this run.
pub fn in_between(key: &str) -> bool {
    state().lock().unwrap().in_between.contains(key)
}

fn on_event(room: &str, my: &str, direct: bool, engine: &Weak<Engine>, e: Event) {
    let progress = matches!(e, Event::Upload { .. } | Event::File { .. });
    // A room's message may come from another device of ours through any room (`devices`): it
    // is that room's.
    let other_room = match &e {
        Event::Message { msg, .. } if msg.conv.starts_with("room:") && engine.upgrade().is_some_and(|x| x.room() != msg.conv) => msg.conv.strip_prefix("room:").map(String::from),
        _ => None,
    };
    let room = other_room.as_deref().unwrap_or(room);
    if let Event::Busy { peer, since, now } = e {
        crate::devices::heard(room, peer, since.is_some());
        return crate::devices::on_busy(since, now);
    }
    if let Event::Hidden { rooms } = e {
        return crate::hidden::heard(rooms);
    }
    if let Event::StillAsked { peer } = e {
        return crate::stills::asked(room, peer);
    }
    if let Event::Still { peer, ms, jpeg } = e {
        return crate::stills::came(room, peer, ms, &jpeg);
    }
    if let Event::Message { msg, .. } = &e {
        *NEW_IN.lock().unwrap().entry(msg.conv.clone()).or_default() |= msg.author == my;
    }
    // Where its pictures are asked for. Its author is in its room or, of a private one that came
    // through our devices' room, wherever they are now; nowhere: they come on a click.
    let carrier = match &e {
        Event::Message { msg, .. } if other_room.is_some() || crate::devices::is_ours(room) => {
            let own = other_room.as_deref().and_then(self::engine).map(|(e, _)| e);
            own.or_else(|| engines().into_iter().find(|x| x.peers().iter().any(|(_, k, _)| *k == msg.author))).map(|e| Arc::downgrade(&e))
        }
        _ => Some(engine.clone()),
    };
    let mut direct_step = None;
    let mut count_again = matches!(e, Event::Read);
    // Told in every room: our other devices may be in one that this engine is not of.
    if let Event::Cancelled { id } = &e {
        engines().iter().for_each(|x| x.tell_cancelled(id));
    }
    // Whether files from its author may come by themselves here (0.5: only once allowed, for
    // the person or the room; a "no" anywhere stops them). Looked up before the chat's lock:
    // a direct connection's room is its pair, read under that same lock.
    let auto_allowed = match &e {
        Event::Message { msg, .. } if msg.author != my => crate::file_rights::auto_ok(&msg.author, crate::file_rights::room_scope(room).as_deref(), crate::server_of_room(room).as_deref()),
        _ => false,
    };
    // A file come here: what is inside it, looked at once (16 bytes), off the UI's thread.
    let assessed = match &e {
        Event::File { file_id, state: chat::FileState::Done { path } } => Some((file_id.clone(), chat::files::assess(&path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), path))),
        _ => None,
    };
    // The name to show for someone (looked up before the chat's lock: it reads the store). The
    // one a member online proved stays: one on an old message of theirs does not replace it.
    let named = engine.upgrade().and_then(|en| match &e {
        Event::Message { msg, live } => (*live || !en.peers().iter().any(|(_, k, _)| *k == msg.author)).then(|| en.person_name(&msg.name, &msg.author)),
        Event::Peer { key, name, .. } | Event::Direct { key, name, .. } => Some(en.person_name(name, key)),
        _ => None,
    });
    let mut st = state().lock().unwrap();
    if let Some((id, a)) = assessed {
        st.assessed.insert(id, a);
    }
    match e {
        Event::Message { msg, live } => {
            // Pictures up to 5 MB from others come by themselves once allowed (`auto_allowed`,
            // 0.5; before: always), shown in the chat. A picture
            // by its name's extension, never by the type the sender wrote: "setup.exe" said to
            // be image/png came to the Downloads folder with no click (review 2026-12-02).
            let auto: Vec<String> = msg
                .files
                .iter()
                .filter(|f| auto_allowed && std::env::var_os("STREAMER_DEBUG_CHAT_NO_AUTO").is_none() && msg.author != my && f.size <= chat::files::AUTO_IMAGE)
                .filter(|f| auto_picture(f))
                .map(|f| f.file_id.clone())
                .collect();
            if let Some(carrier) = carrier {
                for id in auto {
                    auto_download(carrier.clone(), id, msg.author.clone());
                }
            }
            if let Some(n) = named {
                st.names.insert(msg.author.clone(), n);
            }
            // A private chat is one, whichever room it came through (it lives on "Home").
            let dm = msg.conv.starts_with("dm:");
            count_again = msg.author != my;
            // A sound for a new message from someone else, unless it shows in front of us now.
            // (Not for ones caught up on after being away.)
            let seen_now = st.seen_coming(&msg.conv) && FOCUSED.load(Ordering::Relaxed);
            if live && msg.author != my && !seen_now && sounds() {
                let mut last = LAST_DING.lock().unwrap();
                if last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_secs(2)) {
                    *last = Some(std::time::Instant::now());
                    // A private message and one in a room's chat sound different (2026-12-01).
                    // STREAMER_DEBUG_ONE_MESSAGE_SOUND: the same sound (the spoiled variant).
                    let room_cue = !dm && std::env::var_os("STREAMER_DEBUG_ONE_MESSAGE_SOUND").is_none();
                    eprintln!("chat: sound for a {} message", if room_cue { "room" } else { "private" });
                    media::sounds::play(if room_cue { media::sounds::Cue::RoomMessage } else { media::sounds::Cue::Message });
                }
            }
        }
        Event::Peer { key, name, .. } => {
            // Proven on a link now: no one in between there (a notice raised by someone who
            // only said this key goes, round 5 of the review).
            st.in_between.remove(&key);
            // A direct connection has one other side: the pair is theirs and ours.
            if direct && key != my {
                // STREAMER_DEBUG_PAIR_RANDOM: a new id each connection, as the hidden
                // "direct-<random>" chat had (the spoiled variant).
                let pair = if std::env::var_os("STREAMER_DEBUG_PAIR_RANDOM").is_some() { format!("pair:{}", chat::model::random_id()) } else { chat::pair_id(my, &key) };
                if st.direct_pair.is_none() {
                    eprintln!("chat: direct pair {pair}");
                    st.direct_pair = Some(pair);
                }
            }
            if key != my {
                st.names.insert(key, named.unwrap_or(name));
            }
        }
        Event::Upload { file_id, peer, sent, size } => {
            st.uploads.entry(file_id).or_default().insert(peer, (sent, size));
        }
        Event::Direct { key, name, what, id, text, .. } => direct_step = Some((key, named.unwrap_or(name), what, id, text)),
        // The links know (`attach`), the UI reads it there.
        Event::TooOld { .. } | Event::Invited { .. } => {}
        Event::InBetween { key, name, .. } => {
            eprintln!("chat: someone is in between on the link with a member ({})", crate::api::loggable(&name));
            st.in_between.insert(key);
        }
        Event::KeyChanged { key, name } => {
            eprintln!("chat: the security key of a member changed ({})", crate::api::loggable(&name));
            st.key_changed.insert(key);
        }
        // What one not shown took of our files is not told as they leave either (`chat_uploads`).
        Event::PeerGone { peer } if engine.upgrade().is_some_and(|x| x.hides(peer)) => st.uploads.values_mut().for_each(|m| {
            m.remove(&peer);
        }),
        Event::Delivered { .. } | Event::PeerGone { .. } | Event::File { .. } | Event::Busy { .. } | Event::Hidden { .. } | Event::Read | Event::Folded { .. } | Event::Cancelled { .. } | Event::StillAsked { .. } | Event::Still { .. } => {}
    }
    drop(st);
    if count_again {
        recount();
        read_viewed();
    }
    // A direct connection's step from a private chat: handled out of the chat's lock.
    if let Some((key, name, what, id, text)) = direct_step {
        crate::dm_direct::on_step(room, &key, &name, &what, &id, &text);
    }
    if progress {
        FILE_GEN.fetch_add(1, Ordering::SeqCst);
    } else {
        GEN.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn chat_gen() -> u64 {
    GEN.load(Ordering::SeqCst)
}

fn engine(room: &str) -> Option<(Arc<Engine>, bool)> {
    let st = state().lock().unwrap();
    let r = st.rooms.get(room)?;
    Some((r.engine.clone(), r.session.upgrade().is_some()))
}

/// Tells the phones of who is away that we did `event` in `room` (`chat::push::STREAM`, `VOICE`).
pub(crate) fn push_event(room: &str, event: &'static str) {
    if let Some((e, true)) = engine(room) {
        e.push_event(event);
    }
}

/// Sends a direct connection's step to `key` over room `room`'s chat links (`dm_direct`).
pub(crate) fn send_direct(room: &str, key: &str, what: &str, id: &str, text: &str) -> bool {
    engine(room).filter(|(_, alive)| *alive).is_some_and(|(e, _)| e.send_direct(key, what, id, text))
}

/// Asks the member `peer` for a picture of their stream (`stills`).
pub(crate) fn ask_still(room: &str, peer: u64) {
    if let Some((e, true)) = engine(room) {
        e.ask_still(peer);
    }
}

pub(crate) fn send_still(room: &str, peer: u64, ms: u64, jpeg: &str) {
    if let Some((e, true)) = engine(room) {
        e.send_still(peer, ms, jpeg);
    }
}

/// Whether an animated picture (GIF or WebP) of `w`x`h` may be drawn: its blocks sound
/// (`chat::files::animation_frames`), and decoded once here, as GPUI would, within 512 MB and
/// with all its frames at full size within 256 MB, without an error (a decoder error GPUI only
/// logs and tries again for ever: rounds 2 and 3 of the 0.5 review); the file 16 MB at most.
/// Counted once per file as it is now (its size and time), on one worker off the UI's thread:
/// None until then (the chat is drawn again when it is known).
pub fn animation_ok(path: &std::path::Path, w: u32, h: u32) -> Option<bool> {
    type Key = (std::path::PathBuf, u64, Option<std::time::SystemTime>);
    static SEEN: OnceLock<Mutex<HashMap<Key, Option<bool>>>> = OnceLock::new();
    static WORK: OnceLock<Option<std::sync::mpsc::Sender<(Key, u32, u32)>>> = OnceLock::new();
    chat::ui_thread::disk("an animation");
    let meta = std::fs::metadata(path).ok()?;
    let key: Key = (path.to_path_buf(), meta.len(), meta.modified().ok());
    let seen = SEEN.get_or_init(Default::default);
    if let Some(v) = seen.lock().unwrap().get(&key) {
        return *v;
    }
    let work = WORK.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<(Key, u32, u32)>();
        std::thread::Builder::new()
            .name("chat-animations".into())
            .spawn(move || {
                for (key, w, h) in rx {
                    // A decoder that panics takes nothing down: that file is no picture.
                    let ok = key.1 <= 16 << 20 && std::panic::catch_unwind(|| animation_decodes(&key.0, w, h)).unwrap_or_else(|_| {
                        eprintln!("chat: an animation's decoder broke; shown as a file");
                        false
                    });
                    SEEN.get_or_init(Default::default).lock().unwrap().insert(key, Some(ok));
                    bump();
                }
            })
            .map_err(|e| eprintln!("chat: no thread for animations ({e}): they show as files"))
            .ok()
            .map(|_| tx)
    });
    let Some(tx) = work else {
        seen.lock().unwrap().insert(key, Some(false));
        return Some(false);
    };
    seen.lock().unwrap().insert(key.clone(), None);
    if tx.send((key.clone(), w, h)).is_err() {
        seen.lock().unwrap().insert(key, Some(false));
        return Some(false);
    }
    None
}

/// `animation_ok`'s check: the walk, then every frame decoded (none kept).
fn animation_decodes(path: &std::path::Path, w: u32, h: u32) -> bool {
    use image::AnimationDecoder as _;
    const BUDGET: u64 = 256 << 20;
    if !chat::files::animation_frames(path).is_some_and(|n| n.saturating_mul(w as u64 * h as u64 * 4) <= BUDGET) {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else { return false };
    let r = std::io::BufReader::new(file);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 << 20);
    limits.max_image_width = Some(w);
    limits.max_image_height = Some(h);
    let frames: Box<dyn Iterator<Item = image::ImageResult<image::Frame>>> = match chat::files::sniff_kind(path) {
        Some("gif") => match image::codecs::gif::GifDecoder::new(r) {
            Ok(mut d) => {
                if image::ImageDecoder::set_limits(&mut d, limits).is_err() {
                    return false;
                }
                Box::new(d.into_frames())
            }
            Err(_) => return false,
        },
        Some("webp") => match image::codecs::webp::WebPDecoder::new(r) {
            Ok(mut d) => {
                if image::ImageDecoder::set_limits(&mut d, limits).is_err() {
                    return false;
                }
                if !d.has_animation() {
                    return true;
                }
                Box::new(d.into_frames())
            }
            Err(_) => return false,
        },
        _ => return false,
    };
    let mut n = 0u64;
    for f in frames {
        if f.is_err() {
            return false;
        }
        n += 1;
        if n.saturating_mul(w as u64 * h as u64 * 4) > BUDGET {
            return false;
        }
    }
    n > 0
}

/// The UI draws the chat again (`chat_gen`).
pub(crate) fn bump() {
    GEN.fetch_add(1, Ordering::SeqCst);
}

/// The last name seen for a key.
pub fn name_of(key: &str) -> Option<String> {
    state().lock().unwrap().names.get(key).cloned()
}

/// Our name in room `room`'s chat.
pub(crate) fn my_name_in(room: &str) -> Option<String> {
    engine(room).map(|(e, _)| e.my_name())
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatConv {
    /// "room:..." or "dm:...".
    pub conv: String,
    /// The other person's name in a private chat (empty for the room's).
    pub name: String,
    /// Their key, in a private chat.
    pub key: Option<String>,
    pub unread: u32,
    /// Someone it is for is online, or their phone is told (a message can go).
    pub online: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MsgView {
    pub id: String,
    pub author: String,
    pub name: String,
    pub mine: bool,
    pub ts: i64,
    pub text: String,
    pub embeds: Vec<Embed>,
    pub files: Vec<chat::FileRef>,
    /// For our own messages: how many have it.
    pub delivered: usize,
    /// Ours, and nobody has it yet: it can be taken back (`chat_take_back`).
    pub can_cancel: bool,
    /// Passed on by someone else, and nothing speaks here for its author (`Engine::history_all`).
    pub folded: bool,
}

fn msg_view(e: &Engine, m: chat::Message) -> MsgView {
    let mine = m.author == e.my_key();
    let delivered = if mine { e.delivered(&m.id) } else { 0 };
    MsgView { name: e.name_shown(&m), delivered, can_cancel: mine && delivered == 0 && e.can_cancel(&m.id), folded: false, id: m.id, mine, author: m.author, ts: m.ts, text: m.text, embeds: m.embeds, files: m.files }
}

/// A room's chats: its own first, then private ones (with history or with someone online
/// now), newest first.
pub fn chat_convs(room: &str) -> Vec<ChatConv> {
    let Some((e, alive)) = engine(room) else { return vec![] };
    let me = e.my_key().to_string();
    let peers = if alive { shown(&e) } else { vec![] };
    let history = e.history_convs();
    name_from_history(&e, &history, &me);
    let st = state().lock().unwrap();
    let unread = |c: &str| st.unread_in(c);
    let room_conv = e.room().to_string();
    // A direct connection: only the private chat with the other person (and those before).
    let direct = room_conv.starts_with("room:direct-");
    let mut out = if direct { vec![] } else { vec![ChatConv { conv: room_conv.clone(), name: String::new(), key: None, unread: unread(&room_conv), online: !peers.is_empty() || (alive && e.push_reaches(&room_conv)) }] };
    let mut seen = std::collections::HashSet::new();
    for c in history {
        if let Some((a, b)) = chat::dm_keys(&c) {
            let other = if a == me { b } else { a }.to_string();
            seen.insert(other.clone());
            out.push(ChatConv { conv: c.clone(), name: st.names.get(&other).cloned().unwrap_or_else(|| other.chars().take(8).collect::<String>()), unread: unread(&c), online: peers.iter().any(|(_, k, _)| *k == other), key: Some(other) });
        }
    }
    out
}

/// The members online in a room's chat (proven and let in): (session id, key, name). Without
/// those not shown there (`hidden`): they are offline for the user.
pub fn chat_peers(room: &str) -> Vec<(u64, String, String)> {
    engine(room).filter(|(_, alive)| *alive).map(|(e, _)| shown(&e)).unwrap_or_default()
}

/// The same with those not shown: who a message really goes to. Not for the user's eyes.
pub(crate) fn chat_linked(room: &str) -> Vec<(u64, String, String)> {
    engine(room).filter(|(_, alive)| *alive).map(|(e, _)| e.peers()).unwrap_or_default()
}

fn shown(e: &Engine) -> Vec<(u64, String, String)> {
    e.peers().into_iter().filter(|(_, k, _)| !e.is_hidden(k)).collect()
}

/// The private chat with `key`.
pub fn chat_dm(key: &str) -> Option<String> {
    Some(chat::dm_conv(&my_key()?, key))
}

/// A chat's last `limit` messages, oldest first, the folded ones too (`MsgView::folded`).
pub fn chat_messages(room: &str, conv: &str, limit: usize) -> Vec<MsgView> {
    let Some((e, _)) = engine(room) else { return vec![] };
    e.history_all(conv, None, limit).into_iter().map(|(m, folded)| MsgView { folded, ..msg_view(&e, m) }).collect()
}

/// These folded messages were looked at, here and for our other devices. Off the UI's thread (it
/// writes the store).
pub fn looked_at(room: &str, ids: &[String]) {
    let Some((e, _)) = engine(room) else { return };
    e.looked_at(ids);
    engines().iter().for_each(|e| e.tell_read(ids));
}

/// The user trusts whoever wrote the folded message `id` in `room`, here now or not: what they
/// wrote is like any other, and they are let in. Off the UI's thread (it writes the store).
pub fn trust_author(room: &str, id: &str) {
    let Some((name, key)) = engine(room).and_then(|(e, _)| e.trust_author(id)) else { return };
    eprintln!("chat: the user trusted the author of a message ({})", crate::api::loggable(&name));
    // (Also while they are not shown: `held_keys` leaves those out.)
    let held: Vec<u64> = state().lock().unwrap().held.iter().filter(|h| h.room == room && h.key == key).map(|h| h.peer).collect();
    held.into_iter().for_each(|peer| trust_held(room, peer, &key));
    bump();
}

/// A chat's messages before `before` (ms; None: up to now), the last `limit`, oldest first,
/// without the folded ones.
pub fn chat_messages_before(room: &str, conv: &str, before: Option<i64>, limit: usize) -> Vec<MsgView> {
    let Some((e, _)) = engine(room) else { return vec![] };
    e.history(conv, before, limit).into_iter().map(|m| msg_view(&e, m)).collect()
}

/// Takes back our message `id`, which nobody has yet: here and on our other devices. False: it
/// is too late. (Then, and when someone turns out to have it, it stays: `Engine::cancel`.)
pub fn chat_take_back(id: &str) -> bool {
    let done = engines().first().is_some_and(|e| e.cancel(id).inspect_err(|e| eprintln!("chat: a message is not taken back: {e:?}")).is_ok());
    bump();
    done
}

/// A chat was read (here, or through the local API): also for our other devices, in whichever
/// room each is.
pub fn chat_mark_read(conv: &str) {
    let all = engines();
    let Some(e) = all.first() else { return };
    let ids = e.read_chat(conv);
    if !ids.is_empty() {
        all.iter().for_each(|e| e.tell_read(&ids));
    }
    // Also with none: a message counted may have been pruned since.
    recount();
}

/// The unread messages by chat, looked up anew. (The store is one: any engine reads it.)
fn recount() {
    // One at a time: a count looked up before another is not put in place after it.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = engines().first().cloned() else { return };
    let now: HashMap<String, u32> = e.unread().into_iter().collect();
    let mut st = state().lock().unwrap();
    if st.unread != now {
        st.unread = now;
        GEN.fetch_add(1, Ordering::SeqCst);
    }
}

/// The chat on screen is read when the person is there to see it.
fn read_viewed() {
    if FOCUSED.load(Ordering::Relaxed) {
        let conv = state().lock().unwrap().viewing_unread();
        // Asked only then: what it takes is not for every draw.
        if let Some(conv) = conv.filter(|_| crate::idle::at_hand()) {
            // One at a time (a slow or full disk): asked again by the next draw, or the ticker.
            static READING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !READING.swap(true, Ordering::SeqCst) {
                std::thread::spawn(move || {
                    chat_mark_read(&conv);
                    READING.store(false, Ordering::SeqCst);
                });
            }
        }
    }
}

/// Off the caller's thread, which may draw the window: the store is written to.
fn read_soon(convs: Vec<String>) {
    std::thread::spawn(move || convs.iter().for_each(|c| chat_mark_read(c)));
}

impl State {
    /// How many messages of `conv` count as unread: of the chat on screen none.
    fn unread_in(&self, conv: &str) -> u32 {
        if self.shown == Shown::History && self.viewing.as_ref().is_some_and(|(_, c)| c == conv) {
            return 0;
        }
        self.unread.get(conv).copied().unwrap_or(0)
    }

    /// Whether a message that comes to `conv` now shows in the window.
    fn seen_coming(&self, conv: &str) -> bool {
        self.shown != Shown::Nowhere && self.viewing.as_ref().is_some_and(|(_, c)| c == conv)
    }

    /// The chat on screen, when some of it is not read.
    fn viewing_unread(&self) -> Option<String> {
        self.viewing.as_ref().filter(|_| self.shown == Shown::History).map(|(_, c)| c).filter(|c| self.unread.contains_key(*c)).cloned()
    }

    /// Puts another chat on screen; gives those read by that: going from one chat to another
    /// is the person's own doing, so both were in front of them. (Its history opening is not
    /// always: a stream that ends brings it back.)
    fn view(&mut self, v: Option<(String, String)>, shown: Shown) -> Vec<String> {
        if self.viewing == v {
            self.shown = shown;
            return vec![];
        }
        let left = self.viewing_unread();
        let moved = self.viewing.is_some() && v.is_some();
        self.viewing = v;
        self.shown = shown;
        left.into_iter().chain(self.viewing_unread()).filter(|_| moved).collect()
    }
}

/// The chat on screen (None: none). It counts as read here at once; for our other devices, and
/// after a restart, once the person is there to see it. With its history not shown it stays
/// unread until that opens. Called at every draw.
pub fn chat_viewing(v: Option<(String, String)>, shown: Shown) {
    let (read, turned) = {
        let mut st = state().lock().unwrap();
        let before = st.shown;
        (st.view(v, shown), (before == Shown::History) != (shown == Shown::History))
    };
    if turned {
        GEN.fetch_add(1, Ordering::SeqCst);
    }
    if read.is_empty() {
        read_viewed();
    } else {
        GEN.fetch_add(1, Ordering::SeqCst);
        read_soon(read);
    }
}

/// Unread messages in one chat: a short look at the counts, no store read (`chat_dms` reads the
/// whole history).
pub fn chat_unread_of(conv: &str) -> u32 {
    state().lock().unwrap().unread_in(conv)
}

/// Unread messages by room code (its own chat; private chats are counted on "Home",
/// `chat_unread_dms`), of the rooms that can be opened here.
pub fn chat_unread_rooms() -> HashMap<String, u32> {
    let st = state().lock().unwrap();
    st.rooms.keys().map(|r| (r.clone(), st.unread_in(&chat::room_conv(r)))).filter(|(_, n)| *n > 0).collect()
}

/// Unread private messages, all together.
pub fn chat_unread_dms() -> u32 {
    let st = state().lock().unwrap();
    st.unread.keys().filter(|c| c.starts_with("dm:")).map(|c| st.unread_in(c)).sum()
}

/// A private chat for "Home": with whom, unread, and the room it can go through now (one
/// where they are online), if any.
#[derive(Clone, Debug, PartialEq)]
pub struct DmItem {
    pub conv: String,
    pub key: String,
    pub name: String,
    pub unread: u32,
    pub via: Option<String>,
    /// The room whose chat tells their phone while they are away, if one does.
    pub phone: Option<String>,
    /// A room they are in without being shown there: a message reaches them, and they are offline
    /// for the user as anywhere else.
    pub quietly: Option<String>,
    /// Has messages (else: someone online in a shared room, no chat yet).
    pub history: bool,
}

impl DmItem {
    /// The room whose chat takes a message to this person, if one does: where they are online,
    /// else the one that tells their phone.
    pub fn carrier(&self) -> Option<String> {
        self.via.clone().or_else(|| self.quietly.clone()).or_else(|| self.phone.clone())
    }

    /// Whether the user is told that a message reaches them. Not of one who is in a room without
    /// being shown: that would tell of them.
    pub fn reached(&self) -> bool {
        self.via.is_some() || self.phone.is_some()
    }
}

/// Names for the other person of private chats not yet named in this run, from their last kept
/// message there: names were learnt only from messages and members coming, so after a restart a
/// chat with someone offline showed their key (2026-12-06). Once per person (then in `names`).
fn name_from_history(e: &Engine, convs: &[String], me: &str) {
    let missing: Vec<(String, String)> = {
        let st = state().lock().unwrap();
        convs
            .iter()
            .filter_map(|c| {
                let (a, b) = chat::dm_keys(c)?;
                let other = if a == me { b } else { a };
                (!st.names.contains_key(other)).then(|| (c.clone(), other.to_string()))
            })
            .collect()
    };
    for (c, other) in missing {
        // The newest of theirs among the last 200 (a long one-sided run can leave none: then
        // the key, as before, until they write or come).
        let name = e.history(&c, None, 200).into_iter().rev().find(|m| m.author == other && !m.name.is_empty()).map(|m| e.person_name(&m.name, &m.author));
        if let Some(n) = name {
            state().lock().unwrap().names.entry(other).or_insert(n);
        }
    }
}

/// Every private chat: those with history (newest first), then people online in a shared
/// room with none yet.
pub fn chat_dms() -> Vec<DmItem> {
    let Some(me) = my_key() else { return vec![] };
    let engines: Vec<(String, Arc<Engine>, bool)> = state().lock().unwrap().rooms.iter().map(|(r, x)| (r.clone(), x.engine.clone(), x.session.upgrade().is_some())).collect();
    // Who is online where: key -> (room, name).
    let mut online: HashMap<String, (String, String)> = HashMap::new();
    let mut quietly: HashMap<String, String> = HashMap::new();
    for (r, e, alive) in &engines {
        if *alive {
            for (_, k, n) in e.peers() {
                if e.is_hidden(&k) {
                    quietly.entry(k).or_insert(r.clone());
                    continue;
                }
                let n = e.person_name(&n, &k);
                online.entry(k).or_insert((r.clone(), n));
            }
        }
    }
    let convs = engines.first().map(|(_, e, _)| e.history_convs()).unwrap_or_default();
    if let Some((_, e, _)) = engines.first() {
        name_from_history(e, &convs, &me);
    }
    let mut phones: HashMap<String, String> = convs.iter().filter_map(|c| engines.iter().find(|(_, e, alive)| *alive && e.push_reaches(c)).map(|(r, ..)| (c.clone(), r.clone()))).collect();
    let st = state().lock().unwrap();
    let mut out = vec![];
    let mut listed = std::collections::HashSet::new();
    for c in convs {
        let Some((a, b)) = chat::dm_keys(&c) else { continue };
        let other = if a == me { b } else { a }.to_string();
        listed.insert(other.clone());
        let on = online.get(&other);
        out.push(DmItem { unread: st.unread_in(&c), name: st.names.get(&other).cloned().or_else(|| on.map(|o| o.1.clone())).unwrap_or_else(|| other.chars().take(8).collect::<String>()), via: on.map(|o| o.0.clone()), phone: phones.remove(&c), quietly: quietly.remove(&other), conv: c, key: other, history: true });
    }
    let mut extra: Vec<DmItem> = online.iter().filter(|(k, _)| !listed.contains(*k)).map(|(k, (r, n))| DmItem { conv: chat::dm_conv(&me, k), key: k.clone(), name: n.clone(), unread: 0, via: Some(r.clone()), phone: None, quietly: None, history: false }).collect();
    extra.sort_by(|a, b| a.name.cmp(&b.name));
    out.extend(extra);
    out
}

/// Any room with a chat (a private chat's history is read through any: the store is one).
/// A message found by `chat_search`, and the chat it is in.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub conv: String,
    pub msg: MsgView,
}

/// Searches the kept messages. `q.convs` empty: every chat that can be opened here (the
/// connected rooms' and our private ones).
pub fn chat_search(mut q: chat::Search, limit: usize) -> Vec<Found> {
    // STREAMER_DEBUG_SEARCH_SLOW_MS=<ms>: a search takes that much longer (tests).
    if let Some(ms) = std::env::var("STREAMER_DEBUG_SEARCH_SLOW_MS").ok().and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
    let engines: Vec<Arc<Engine>> = state().lock().unwrap().rooms.values().map(|r| r.engine.clone()).collect();
    let Some(e) = engines.first().cloned() else { return vec![] };
    if q.convs.is_empty() {
        let mut all: Vec<String> = engines.iter().flat_map(|e| e.history_convs()).collect();
        all.extend(state().lock().unwrap().rooms.keys().filter(|r| !crate::devices::is_ours(r)).map(|r| chat::room_conv(r)));
        all.sort();
        all.dedup();
        q.convs = all;
    }
    e.search(&q, limit).into_iter().map(|m| Found { conv: m.conv.clone(), msg: msg_view(&e, m) }).collect()
}

/// A room whose engine reads every private chat: one we are connected to, if there is one, as
/// only that takes a message (`chat_waits`).
pub fn chat_any_room() -> Option<String> {
    let st = state().lock().unwrap();
    st.rooms.iter().find(|(_, r)| r.session.upgrade().is_some()).or_else(|| st.rooms.iter().next()).map(|(room, _)| room.clone())
}

/// Sends `text` to a room's chat `conv`, after all we sent there before; the answer comes once
/// it went. With a link in it and `previews` on, the preview is fetched first (up to a few
/// seconds). The place in the order is taken here, not when the answer is waited for: a message
/// gets its time only when it goes, so one asked later could go before it.
pub fn chat_send(room: &str, conv: &str, text: &str, previews: bool) -> Receiver<Result<(), String>> {
    let (room, to, text) = (room.to_string(), conv.to_string(), text.to_string());
    queue::add_brief(queue::Group::Chat(conv.into()), move || chat_send_now(&room, &to, &text, previews && !queue::ending()))
}

/// Files that were not shared, with their text, and why.
#[derive(Debug, PartialEq)]
pub struct NotShared {
    /// Empty: none of the files was there.
    pub error: String,
    pub text: String,
    pub files: Vec<std::path::PathBuf>,
}

/// Shares the files `find` gives in a room's chat `conv`, with `text` (which may be empty), after
/// all we sent there before; the answer comes once they went. They are looked for and hashed
/// (a second or so a gigabyte) in their turn, so what is sent next waits for them.
pub fn chat_share(room: &str, conv: &str, text: &str, find: impl FnOnce() -> Vec<std::path::PathBuf> + Send + 'static) -> Receiver<Result<(), NotShared>> {
    let (room, to, text) = (room.to_string(), conv.to_string(), text.to_string());
    queue::add(queue::Group::Chat(conv.into()), move || share_in_parts(text, find(), |text, files| chat_share_now(&room, &to, text, files)))
}

/// At most ten files a message: more go in more messages, the text with the first (the rest
/// were dropped without a word, review 2026-12-02). What was not sent comes back.
fn share_in_parts(text: String, files: Vec<std::path::PathBuf>, mut share: impl FnMut(&str, &[std::path::PathBuf]) -> Result<(), String>) -> Result<(), NotShared> {
    if files.is_empty() {
        return Err(NotShared { error: String::new(), text, files });
    }
    for (i, part) in files.chunks(chat::MAX_FILES).enumerate() {
        let shared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| share(if i == 0 { &text } else { "" }, part)));
        if let Err(error) = shared.unwrap_or_else(|_| Err("internal error".into())) {
            return Err(NotShared { error, text: if i == 0 { text } else { String::new() }, files: files[i * chat::MAX_FILES..].to_vec() });
        }
    }
    Ok(())
}

fn chat_send_now(room: &str, conv: &str, text: &str, previews: bool) -> Result<(), String> {
    let (e, alive) = engine(room).ok_or("no chat in this room")?;
    if !alive {
        return Err("offline".into());
    }
    let links: Vec<String> = if previews { chat::markup::links(text).into_iter().take(chat::model::MAX_EMBEDS).map(|u| u.to_string()).collect() } else { vec![] };
    // A slow page must not cost the text as the app ends: it goes without a preview then.
    let embeds = if links.is_empty() { None } else { queue::unless_app_ends(move || links.iter().filter_map(|u| preview_of(u)).collect()) };
    e.send_with(conv, text, None, embeds.unwrap_or_default()).map(|_| ()).map_err(|e| format!("{e:?}"))
}

/// A link's preview; a page that breaks our reading of it has none, the message goes all the same.
fn preview_of(url: &str) -> Option<chat::Embed> {
    std::panic::catch_unwind(|| crate::preview::fetch(url)).unwrap_or_else(|_| {
        eprintln!("chat: reading a link for its preview broke; sent without it");
        None
    })
}

fn chat_share_now(room: &str, conv: &str, text: &str, paths: &[std::path::PathBuf]) -> Result<(), String> {
    let (e, alive) = engine(room).ok_or("no chat in this room")?;
    if !alive {
        return Err("offline".into());
    }
    e.share(conv, text, paths).map(|_| ()).map_err(|e| format!("{e:?}"))
}

pub fn chat_file_state(room: &str, file_id: &str) -> chat::FileState {
    engine(room).map(|(e, _)| e.file_state(file_id)).unwrap_or(chat::FileState::Remote)
}

/// Whose file `file_id` is here: its first message's owner (`Engine::file_owner`).
pub fn chat_file_owner(room: &str, file_id: &str) -> Option<String> {
    engine(room).and_then(|(e, _)| e.file_owner(file_id))
}

pub fn chat_download(room: &str, file_id: &str) -> Result<(), String> {
    let (e, _) = engine(room).ok_or("no chat in this room")?;
    e.download(file_id)
}

pub fn chat_cancel(room: &str, file_id: &str) {
    if let Some((e, _)) = engine(room) {
        e.cancel_download(file_id);
    }
}

/// Our upload of a file: each member's (name, bytes sent, size), but those not shown (`hidden`).
pub fn chat_uploads(room: &str, file_id: &str) -> Vec<(String, u64, u64)> {
    let (peers, linked) = (chat_peers(room), chat_linked(room));
    let quiet = |p: &u64| linked.iter().any(|x| x.0 == *p) && !peers.iter().any(|x| x.0 == *p);
    let st = state().lock().unwrap();
    st.uploads.get(file_id).map(|m| m.iter().filter(|(p, _)| !quiet(p)).map(|(p, (s, z))| (peers.iter().find(|x| x.0 == *p).map(|x| x.2.clone()).unwrap_or_else(|| "?".into()), *s, *z)).collect()).unwrap_or_default()
}

/// Our files that someone is still getting.
pub fn chat_uploading() -> HashSet<String> {
    let st = state().lock().unwrap();
    st.uploads.iter().filter(|(_, m)| m.values().any(|(sent, size)| sent < size)).map(|(f, _)| f.clone()).collect()
}

/// Shows a file in Explorer (selected), never opens it.
pub fn reveal(path: &std::path::Path) -> Result<(), String> {
    media::platform::process::show_in_folder(path).map_err(|e| e.to_string())
}

/// File limits while streaming, watching or in voice, so files never crowd out the sound and
/// the picture: `up` for all uploads together, `down` for each download (bytes a second, 0:
/// none). The app works them out once a second (`file_caps`).
pub fn set_caps(up: u64, down: u64) {
    let engines: Vec<Arc<Engine>> = {
        let mut st = state().lock().unwrap();
        if st.caps == (up, down) {
            return;
        }
        st.caps = (up, down);
        st.rooms.values().map(|r| r.engine.clone()).collect()
    };
    eprintln!("chat: file limits now {} up, {} down", if up > 0 { format!("{} KB/s", up / 1024) } else { "none".into() }, if down > 0 { format!("{} KB/s", down / 1024) } else { "none".into() });
    for e in engines {
        e.set_file_caps(up, down);
    }
    GEN.fetch_add(1, Ordering::SeqCst);
}

/// The limits for the state the app is in: streaming (`live_up_mbit`: what the stream sends),
/// watching or in voice holds uploads to a quarter of the upload left over (the settings'
/// upload limit less the stream; at least 256 KB/s); with no limit set, to 1 MB/s while live
/// (the upload carries the stream already) and 2 MB/s when watching or in voice (512 KB/s
/// until 2026-12-05: too slow; the user's call, after review);
/// watching or in voice holds each download to 2 MB/s. `full`: no limits (the setting).
/// Watching held uploads too since 2026-12-01: a viewer's file to the streamer went as fast as
/// it could, over the same path as the stream's repair requests and the voice (review).
pub fn file_caps(live_up_mbit: Option<f64>, watching: bool, voice: bool, upload_limit_mbit: f64, full: bool) -> (u64, u64) {
    const MB: u64 = 1024 * 1024;
    if full {
        return (0, 0);
    }
    let up = if live_up_mbit.is_some() || voice || (watching) {
        if upload_limit_mbit > 0.0 {
            let spare = (upload_limit_mbit - live_up_mbit.unwrap_or(0.0) - 0.1).max(0.0);
            ((spare * 125_000.0 * 0.25) as u64).max(256 * 1024)
        } else if live_up_mbit.is_some() {
            MB
        } else {
            2 * MB
        }
    } else {
        0
    };
    let down = if watching || voice { 2 * MB } else { 0 };
    (up, down)
}

pub fn chat_force(room: &str, file_id: &str) {
    if let Some((e, _)) = engine(room) {
        e.force_file(file_id);
    }
}

pub fn chat_upload_limited(room: &str, file_id: &str) -> bool {
    engine(room).is_some_and(|(e, _)| e.upload_limited(file_id))
}

/// Whether a waiting download waits for a direct connection (too big for the relay).
pub fn chat_needs_direct(room: &str, file_id: &str) -> bool {
    engine(room).is_some_and(|(e, _)| e.needs_direct(file_id))
}

#[cfg(test)]
mod unread_tests {
    use super::{Shown, State};

    #[test]
    fn a_chat_on_screen_has_nothing_unread_and_is_read_when_left() {
        let mut st = State { unread: [("dm:a:b".to_string(), 2), ("room:R".to_string(), 1)].into(), ..Default::default() };
        let at = |c: &str| Some(("R".to_string(), c.to_string()));
        assert_eq!((st.unread_in("dm:a:b"), st.unread_in("room:R"), st.unread_in("room:Q")), (2, 1, 0));
        // The window opened by itself with this chat: maybe nobody is there.
        assert!(st.view(at("room:R"), Shown::History).is_empty());
        assert_eq!((st.unread_in("room:R"), st.viewing_unread().as_deref()), (0, Some("room:R")));
        assert!(st.view(at("room:R"), Shown::History).is_empty(), "drawn again");
        // To another one: someone does that.
        assert_eq!(st.view(at("dm:a:b"), Shown::History), ["room:R", "dm:a:b"]);
        assert!(st.view(None, Shown::History).is_empty());
        assert_eq!(st.unread_in("dm:a:b"), 2, "until it is read in the store");
    }

    /// A stream watched with the history closed: what comes stays unread until it opens.
    #[test]
    fn a_chat_with_its_history_closed_stays_unread() {
        let mut st = State { unread: [("dm:a:b".to_string(), 2), ("room:R".to_string(), 1)].into(), ..Default::default() };
        let at = |c: &str| Some(("R".to_string(), c.to_string()));
        st.view(at("room:R"), Shown::OverStream);
        assert_eq!((st.unread_in("room:R"), st.viewing_unread()), (1, None));
        // It shows over the stream as it comes (no sound), not on our own stream's page.
        assert_eq!((st.seen_coming("room:R"), st.seen_coming("dm:a:b")), (true, false));
        st.view(at("room:R"), Shown::Nowhere);
        assert_eq!((st.seen_coming("room:R"), st.unread_in("room:R")), (false, 1));
        // Opened: on screen, read once the person is there.
        assert!(st.view(at("room:R"), Shown::History).is_empty());
        assert_eq!((st.unread_in("room:R"), st.viewing_unread().as_deref()), (0, Some("room:R")));
        assert!(st.seen_coming("room:R"));
        // Closed again, and to another chat's box: neither is read by that.
        st.view(at("room:R"), Shown::OverStream);
        assert!(st.view(at("dm:a:b"), Shown::OverStream).is_empty());
        assert_eq!((st.unread_in("room:R"), st.unread_in("dm:a:b")), (1, 2));
    }
}

#[cfg(test)]
mod identity_tests {
    use std::sync::{Mutex, OnceLock};

    /// A key that could not be read is asked for again; one read is kept.
    #[test]
    fn a_failed_read_is_not_kept() {
        static KEY: OnceLock<u32> = OnceLock::new();
        let turn = Mutex::new(());
        assert_eq!(super::once_made(&KEY, &turn, || None), None);
        assert_eq!(super::once_made(&KEY, &turn, || Some(1)), Some(&1));
        assert_eq!(super::once_made(&KEY, &turn, || Some(2)), Some(&1));
    }

    /// The same failure at every try is logged once, another one again.
    #[test]
    fn a_failure_is_said_once() {
        let mut said = None;
        assert_eq!(super::news(&mut said, "a".into()).as_deref(), Some("a"));
        assert_eq!(super::news(&mut said, "a".into()), None);
        assert_eq!(super::news(&mut said, "b".into()).as_deref(), Some("b"));
    }
}

#[cfg(test)]
mod held_tests {
    use super::{came_invited, relist, Held};
    use std::sync::Weak;

    /// One the server listed late is let in by itself only with its known key and the name it
    /// proved; the others go on waiting for the user.
    #[test]
    fn one_listed_late_is_let_in_only_as_itself() {
        let h = |peer, unlisted, trusted| Held { room: "R".into(), peer, key: format!("k{peer}"), name: "Bob".into(), shown: Some("?".into()), unlisted, trusted, uninvited: false, on: None, links: Weak::new(), session: Weak::new() };
        // 1: itself; 2: another name; 3: another key; 4: still not listed; 5: held as shown
        // under another name, not as unlisted.
        let mut held = vec![h(1, true, true), h(2, true, true), h(3, true, false), h(4, true, true), h(5, false, true)];
        let good = relist(&mut held, |h| match h.peer {
            2 => Some("Eve".into()),
            4 => None,
            _ => Some("bob".into()),
        });
        assert_eq!(good.iter().map(|h| h.peer).collect::<Vec<_>>(), [1]);
        let left: Vec<_> = held.iter().map(|h| (h.peer, h.shown.as_deref(), h.unlisted)).collect();
        assert_eq!(left, [(2, Some("Eve"), false), (3, None, false), (4, Some("?"), true), (5, Some("?"), false)]);
    }

    /// The room's secret lets in only one who waited for it alone; one the room shows under
    /// another name waits on, no more as one without an invite.
    #[test]
    fn an_invite_does_not_let_in_one_under_another_name() {
        let h = |peer, shown: Option<&str>, uninvited| Held { room: "R".into(), peer, key: format!("k{peer}"), name: "Bob".into(), shown: shown.map(Into::into), unlisted: false, trusted: false, uninvited, on: None, links: Weak::new(), session: Weak::new() };
        // 1: waits for an invite only; 2: shown as another too; 3: held for its key.
        let mut held = vec![h(1, None, true), h(2, Some("Eve"), true), h(3, None, false)];
        let good: Vec<_> = (1..=4).filter_map(|peer| came_invited(&mut held, |h| h.peer == peer)).map(|h| (h.peer, h.trusted, h.uninvited)).collect();
        assert_eq!(good, [(1, true, false)]);
        let left: Vec<_> = held.iter().map(|h| (h.peer, h.trusted, h.uninvited)).collect();
        assert_eq!(left, [(2, true, false), (3, false, false)]);
    }
}

#[cfg(test)]
mod caps_tests {
    use super::file_caps;

    #[test]
    fn limits_follow_what_the_app_does() {
        let mb = 1024 * 1024;
        assert_eq!(file_caps(None, false, false, 0.0, false), (0, 0), "nothing going on");
        assert_eq!(file_caps(Some(8.0), false, false, 0.0, false), (mb, 0), "live, no upload limit known: 1 MB/s");
        assert_eq!(file_caps(Some(8.0), true, true, 0.0, false).0, mb, "live and watching or in voice: still 1 MB/s");
        // 40 Mbit/s upload, 8 for the stream: a quarter of 31.9 Mbit/s, about 1 MB/s.
        assert_eq!(file_caps(Some(8.0), false, false, 40.0, false).0, 996_875);
        assert_eq!(file_caps(Some(15.0), false, false, 16.0, false).0, 256 * 1024, "at least 256 KB/s");
        assert_eq!(file_caps(None, true, false, 0.0, false), (2 * mb, 2 * mb), "watching: uploads held too");
        assert_eq!(file_caps(None, true, false, 40.0, false).0, 1_246_875, "watching, 40 Mbit/s upload: a quarter");
        assert_eq!(file_caps(None, false, true, 0.0, false), (2 * mb, 2 * mb), "in voice: both");
        assert_eq!(file_caps(Some(8.0), true, true, 40.0, true), (0, 0), "full speed set");
    }
}
#[cfg(test)]
mod order_tests {
    use super::{chat_send, chat_share, share_in_parts, NotShared};
    use crate::queue::{add, Group};
    use std::path::PathBuf;
    use std::time::Duration;

    const LONG: Duration = Duration::from_secs(20);

    /// The app's end lets nothing wait, in any chat.
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// While something slow is being sent to a chat, what is sent there next waits for it, in the
    /// order asked; other chats do not.
    #[test]
    fn a_chat_keeps_the_order_and_holds_up_no_other() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let conv = "room:order-a";
        let (looking, looked) = std::sync::mpsc::channel();
        let (go, slow) = std::sync::mpsc::channel::<()>();
        let share = chat_share("no-such-room", conv, "see", move || {
            looking.send(()).unwrap();
            let _ = slow.recv();
            vec!["a".into()]
        });
        // Nobody waits for an answer yet: the places are taken all the same.
        let text = chat_send("no-such-room", conv, "after", false);
        let after = add(Group::Chat(conv.into()), || ());
        looked.recv_timeout(LONG).expect("looked for in its turn");
        let no_room = "no chat in this room".to_string();
        assert_eq!(chat_send("no-such-room", "room:order-b", "hi", false).recv_timeout(LONG), Ok(Err(no_room.clone())));
        assert!(share.try_recv().is_err() && text.try_recv().is_err());
        drop(go);
        after.recv_timeout(LONG).unwrap();
        assert_eq!(share.try_recv(), Ok(Err(NotShared { error: no_room.clone(), text: "see".into(), files: vec!["a".into()] })));
        assert_eq!(text.try_recv(), Ok(Err(no_room)));
    }

    /// The app quits while a file is on its way: the text behind it goes, it is nowhere else.
    #[test]
    fn a_text_behind_a_file_goes_as_the_app_ends() {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let conv = "room:order-end";
        let (_go, slow) = std::sync::mpsc::channel::<()>();
        add(Group::Chat(conv.into()), move || slow.recv());
        let text = chat_send("no-such-room", conv, "after", false);
        crate::leave_everything(&std::sync::Arc::new(crate::App::default()), Duration::ZERO);
        assert_eq!(text.try_recv(), Ok(Err("no chat in this room".into())));
    }

    #[test]
    fn many_files_go_in_more_messages_and_the_rest_comes_back() {
        let files: Vec<PathBuf> = (0..25).map(|i| i.to_string().into()).collect();
        let mut went = vec![];
        assert_eq!(share_in_parts("see".into(), files.clone(), |t, f| Ok(went.push((t.to_string(), f.len())))), Ok(()));
        assert_eq!(went, [("see".to_string(), 10), (String::new(), 10), (String::new(), 5)]);
        let mut n = 0;
        let second_fails = |_: &str, _: &[PathBuf]| {
            n += 1;
            if n == 2 { panic!("a test's own") } else { Ok(()) }
        };
        assert_eq!(share_in_parts("see".into(), files.clone(), second_fails), Err(NotShared { error: "internal error".into(), text: String::new(), files: files[10..].to_vec() }));
        assert_eq!(share_in_parts("see".into(), vec![], |_, _| Ok(())), Err(NotShared { error: String::new(), text: "see".into(), files: vec![] }));
    }
}

#[cfg(test)]
mod auto_tests {
    use super::auto_picture;

    #[test]
    fn pictures_come_by_their_name() {
        let f = |name: &str, mime: &str| chat::FileRef { file_id: "0".repeat(32), sha256: String::new(), name: name.into(), size: 10, mime: mime.into(), owner: String::new(), thumb: None };
        assert!(auto_picture(&f("cat.PNG", "image/png")));
        assert!(auto_picture(&f("cat.jpg", "application/octet-stream")));
        // Said to be a picture, named a program: never by itself.
        assert!(!auto_picture(&f("setup.exe", "image/png")));
        assert!(!auto_picture(&f("x.png.exe", "image/png")));
    }
}

#[cfg(test)]
mod kept_name_tests {
    use super::{chat_gen, chat_uploads, held_keys, name_from_history, on_event, set_hidden, state, trust_author, DmItem, Held, RoomChat};
    use chat::{dm_conv, ChatStore, Engine, Event, Identity, SqliteStore};
    use std::sync::Weak;

    /// After a restart nobody's name is known; a private chat's other person gets theirs from
    /// their last kept message (the newest of theirs), not their key.
    #[test]
    fn a_private_chat_keeps_its_name() {
        let (me, them) = (Identity::generate(), Identity::generate());
        let conv = dm_conv(&me.public(), &them.public());
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let mut store = SqliteStore::memory().unwrap();
        store.add(&them.write(&conv, "Olena", now - 3_000, "hi", None, vec![])).unwrap();
        store.add(&me.write(&conv, "Me", now - 2_000, "hello", None, vec![])).unwrap();
        store.add(&them.write(&conv, "Olena K", now - 1_000, "renamed", None, vec![])).unwrap();
        let key = me.public();
        let e = Engine::new(me, "Me", "room:test".into(), Box::new(store), |_, _| {}, |_| {});
        state().lock().unwrap().names.remove(&them.public());
        name_from_history(&e, &[conv], &key);
        assert_eq!(state().lock().unwrap().names.get(&them.public()).map(String::as_str), Some("Olena K"), "the newest name of theirs");
    }

    /// One who is hidden looks like one who is not there, also in the private chat with them.
    #[test]
    fn the_box_does_not_tell_of_one_not_shown() {
        let dm = |via: Option<&str>, quietly: Option<&str>, phone: Option<&str>| DmItem { conv: "c".into(), key: "k".into(), name: "n".into(), unread: 0, via: via.map(Into::into), phone: phone.map(Into::into), quietly: quietly.map(Into::into), history: true };
        let (hidden, away) = (dm(None, Some("R"), None), dm(None, None, None));
        assert_eq!((hidden.reached(), hidden.carrier().as_deref()), (away.reached(), Some("R")), "yet it goes");
        assert!(dm(Some("R"), None, None).reached() && dm(None, Some("R"), Some("P")).reached());
    }

    /// The file's card says nothing of one who took it without being shown, also once they left.
    #[test]
    fn a_file_does_not_tell_who_took_it_unseen() {
        let e = std::sync::Arc::new(Engine::new(Identity::generate(), "Me", chat::room_conv("took-unseen"), Box::new(SqliteStore::memory().unwrap()), |_, _| {}, |_| {}));
        let all = std::collections::HashSet::from([7, 8]);
        e.set_hidden(std::collections::HashSet::from([7]), &all);
        for peer in [7, 8] {
            on_event("took-unseen", "me", false, &std::sync::Arc::downgrade(&e), Event::Upload { file_id: "took-unseen".into(), peer, sent: 9, size: 9 });
        }
        for peer in [7, 8] {
            on_event("took-unseen", "me", false, &std::sync::Arc::downgrade(&e), Event::PeerGone { peer });
        }
        assert_eq!(chat_uploads("took-unseen", "took-unseen"), [("?".to_string(), 9, 9)], "the one who was shown");
    }

    /// The lists are read again when someone is hidden or shown, and not each second for nothing.
    #[test]
    fn the_lists_are_read_again_when_one_hides() {
        let e = std::sync::Arc::new(Engine::new(Identity::generate(), "Me", chat::room_conv("hides-now"), Box::new(SqliteStore::memory().unwrap()), |_, _| {}, |_| {}));
        state().lock().unwrap().rooms.insert("hides-now".into(), RoomChat { session: Weak::new(), engine: e });
        let ids = std::collections::HashSet::from([7]);
        let was = chat_gen();
        set_hidden("hides-now", ids.clone(), &ids);
        assert_ne!(chat_gen(), was);
        state().lock().unwrap().rooms.remove("hides-now");
    }

    /// Trusted by their message while they are here without being shown: let in, not asked about
    /// once they are shown.
    #[test]
    fn one_not_shown_is_let_in_by_their_message() {
        let (me, them) = (Identity::generate(), Identity::generate());
        let (room, conv, key) = ("trusted-unseen", chat::room_conv("trusted-unseen"), them.public());
        let m = them.write(&conv, "Eve", chat::now_ms(), "hi", None, vec![]);
        let mut store = SqliteStore::memory().unwrap();
        store.add_folded(&m).unwrap();
        let e = std::sync::Arc::new(Engine::new(me, "Me", conv.clone(), Box::new(store), |_, _| {}, |_| {}));
        {
            let mut st = state().lock().unwrap();
            st.rooms.insert(room.into(), RoomChat { session: Weak::new(), engine: e.clone() });
            st.held.push(Held { room: room.into(), peer: 7, key: key.clone(), name: "Eve".into(), shown: None, unlisted: false, trusted: false, uninvited: true, on: None, links: Weak::new(), session: Weak::new() });
        }
        let ids = std::collections::HashSet::from([7]);
        e.set_hidden(ids.clone(), &ids);
        assert!(!held_keys().iter().any(|h| h.room == room), "not asked about while not shown");
        trust_author(room, &m.id);
        e.set_hidden(Default::default(), &ids);
        let asked = held_keys().iter().any(|h| h.room == room);
        state().lock().unwrap().rooms.remove(room);
        assert!(!asked && !e.history(&conv, None, 9).is_empty());
    }
}
