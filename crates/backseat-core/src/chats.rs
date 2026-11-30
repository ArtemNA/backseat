//! The room chat in the app: one chat engine per room (over that session's chat links), all
//! writing to one store, what is unread, and link previews (made here, by the sender: the
//! others never fetch from the site). The UI reads it through the `chat_*` functions and
//! redraws when `chat_gen` changes.
//!
//! Where: %LOCALAPPDATA%\Backseat\chat.db and chat.key (this install's key), or the folder in
//! STREAMER_CHAT_DIR (tests: each app its own). STREAMER_NO_CHAT: no chat at all.

use chat::{Embed, Engine, Event, Identity};
use media::session::Session;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Bumped on every change the UI shows (a message, a delivery, someone proving who they are).
static GEN: AtomicU64 = AtomicU64::new(0);

struct RoomChat {
    session: Weak<Session>,
    engine: Arc<Engine>,
}

#[derive(Default)]
struct State {
    /// By room code.
    rooms: HashMap<String, RoomChat>,
    /// Unread messages by (room, chat).
    unread: HashMap<(String, String), u32>,
    /// The chat on screen (its new messages are read at once).
    viewing: Option<(String, String)>,
    /// The last name seen for each key.
    names: HashMap<String, String>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("STREAMER_CHAT_DIR") {
        return Some(d.into());
    }
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Backseat"))
}

fn identity() -> Option<&'static Identity> {
    static ID: OnceLock<Option<Identity>> = OnceLock::new();
    ID.get_or_init(|| {
        let p = dir()?.join("chat.key");
        Identity::load_or_create(&p).inspect_err(|e| eprintln!("chat: no key: {e}")).ok()
    })
    .as_ref()
}

pub fn enabled() -> bool {
    std::env::var_os("STREAMER_NO_CHAT").is_none()
}

/// This install's chat key (hex), if there is one.
pub fn my_key() -> Option<String> {
    identity().map(|i| i.public())
}

/// Starts the chat of a room session (its links and an engine on them), as `name`.
pub fn attach(s: &Arc<Session>, name: &str) {
    if !enabled() {
        return;
    }
    let (Some(id), Some(dir)) = (identity(), dir()) else { return };
    let store = match chat::SqliteStore::open(&dir.join("chat.db")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("chat: cannot open the store: {e}");
            return;
        }
    };
    let Some(links) = s.start_chat(media::config::IceConfig::default()) else { return };
    let room = s.room.clone();
    let weak_links = Arc::downgrade(&links);
    let my = id.public();
    let ev_room = room.clone();
    let engine = Arc::new(Engine::new(
        id.clone(),
        name,
        chat::room_conv(&room),
        Box::new(store),
        move |to, f| {
            if let Some(l) = weak_links.upgrade() {
                l.send_text(to, f);
            }
        },
        move |e| on_event(&ev_room, &my, e),
    ));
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
    state().lock().unwrap().rooms.insert(room, RoomChat { session: Arc::downgrade(s), engine });
    start_ticker();
    GEN.fetch_add(1, Ordering::SeqCst);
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
            let engines: Vec<Arc<Engine>> = state().lock().unwrap().rooms.values().map(|r| r.engine.clone()).collect();
            for e in engines {
                e.tick();
            }
        })
        .ok();
}

fn on_event(room: &str, my: &str, e: Event) {
    let mut st = state().lock().unwrap();
    match e {
        Event::Message { msg, .. } => {
            st.names.insert(msg.author.clone(), msg.name.clone());
            let here = st.viewing.as_ref().is_some_and(|(r, c)| r == room && *c == msg.conv);
            if msg.author != my && !here {
                *st.unread.entry((room.to_string(), msg.conv.clone())).or_default() += 1;
            }
        }
        Event::Peer { key, name, .. } => {
            st.names.insert(key, name);
        }
        Event::Delivered { .. } | Event::PeerGone { .. } => {}
    }
    drop(st);
    GEN.fetch_add(1, Ordering::SeqCst);
}

pub fn chat_gen() -> u64 {
    GEN.load(Ordering::SeqCst)
}

fn engine(room: &str) -> Option<(Arc<Engine>, bool)> {
    let st = state().lock().unwrap();
    let r = st.rooms.get(room)?;
    Some((r.engine.clone(), r.session.upgrade().is_some()))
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
    /// Someone it is for is online (a message can go).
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
    /// For our own messages: how many have it.
    pub delivered: usize,
}

/// A room's chats: its own first, then private ones (with history or with someone online
/// now), newest first.
pub fn chat_convs(room: &str) -> Vec<ChatConv> {
    let Some((e, alive)) = engine(room) else { return vec![] };
    let me = e.my_key().to_string();
    let peers = if alive { e.peers() } else { vec![] };
    let st = state().lock().unwrap();
    let unread = |c: &str| st.unread.get(&(room.to_string(), c.to_string())).copied().unwrap_or(0);
    let room_conv = e.room().to_string();
    let mut out = vec![ChatConv { conv: room_conv.clone(), name: String::new(), key: None, unread: unread(&room_conv), online: !peers.is_empty() }];
    let mut seen = std::collections::HashSet::new();
    for c in e.history_convs() {
        if let Some((a, b)) = chat::dm_keys(&c) {
            let other = if a == me { b } else { a }.to_string();
            seen.insert(other.clone());
            out.push(ChatConv { conv: c.clone(), name: st.names.get(&other).cloned().unwrap_or_else(|| other[..8].to_string()), unread: unread(&c), online: peers.iter().any(|(_, k, _)| *k == other), key: Some(other) });
        }
    }
    out
}

/// The members online in a room's chat (proven): (session id, key, name).
pub fn chat_peers(room: &str) -> Vec<(u64, String, String)> {
    engine(room).filter(|(_, alive)| *alive).map(|(e, _)| e.peers()).unwrap_or_default()
}

/// The private chat with `key`.
pub fn chat_dm(key: &str) -> Option<String> {
    Some(chat::dm_conv(&my_key()?, key))
}

/// A chat's last `limit` messages, oldest first.
pub fn chat_messages(room: &str, conv: &str, limit: usize) -> Vec<MsgView> {
    let Some((e, _)) = engine(room) else { return vec![] };
    let me = e.my_key().to_string();
    e.history(conv, None, limit)
        .into_iter()
        .map(|m| {
            let mine = m.author == me;
            MsgView { delivered: if mine { e.delivered(&m.id) } else { 0 }, id: m.id, mine, author: m.author, name: m.name, ts: m.ts, text: m.text, embeds: m.embeds }
        })
        .collect()
}

/// The chat on screen (None: none); its unread count goes to 0.
pub fn chat_viewing(v: Option<(String, String)>) {
    let mut st = state().lock().unwrap();
    if let Some(k) = &v {
        if st.unread.remove(k).is_some() {
            GEN.fetch_add(1, Ordering::SeqCst);
        }
    }
    st.viewing = v;
}

/// Unread messages by room code (all its chats).
pub fn chat_unread_rooms() -> HashMap<String, u32> {
    let st = state().lock().unwrap();
    let mut out = HashMap::new();
    for ((r, _), n) in &st.unread {
        *out.entry(r.clone()).or_default() += n;
    }
    out
}

/// Sends `text` to a room's chat `conv`. Blocks a moment when the text has a link and
/// `previews` is on (its preview is fetched first, up to a few seconds).
pub fn chat_send(room: &str, conv: &str, text: &str, previews: bool) -> Result<(), String> {
    let (e, alive) = engine(room).ok_or("no chat in this room")?;
    if !alive {
        return Err("offline".into());
    }
    let embeds = if previews { chat::markup::links(text).into_iter().take(chat::model::MAX_EMBEDS).filter_map(|u| crate::preview::fetch(&u)).collect() } else { vec![] };
    e.send_with(conv, text, None, embeds).map(|_| ()).map_err(|e| format!("{e:?}"))
}
