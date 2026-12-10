//! The chat between this member and the others online in one room, over text frames on the
//! chat links. Per link: both sides say who they are ("hello": their key, name and a fresh
//! nonce) and prove it (a signature over the other's nonce); only then does anything else
//! count. Then each tells what it has ("have": per day of the last 30, a count and a hash of
//! the ids, for the room's chat and the two's private chat); for a day that differs the
//! other asks its ids ("want" / "ids") and fetches what it lacks ("get" / "msg"). A new
//! message goes to everyone online it is for ("msg" live), and each acks it ("ack").
//!
//! A message is accepted only when its author's signature holds, it belongs to a chat this
//! link may carry (the room's; a private chat only between its two), and its time is within
//! the kept 30 days. A synced message only when it was asked for.

use crate::model::{dm_conv, dm_keys, random_hex, verify_sig, Identity, Message, MAX_TEXT};
use crate::store::{ChatStore, DaySum};
use crate::{DAY_MS, KEEP_DAYS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
pub use crate::files::FileState;

pub type PeerId = u64;

/// A frame's most bytes (a data channel message must stay within 64 KB).
pub const MAX_FRAME: usize = 60_000;
/// Live messages a member may send a second; more are dropped.
const LIVE_PER_SEC: u32 = 20;
/// A message may be this far ahead of our clock (the author's clock runs fast).
const AHEAD_MS: i64 = 10 * 60_000;
/// Ids per "ids" frame, and per "get".
const IDS_PER_FRAME: usize = 1000;
const GET_PER_FRAME: usize = 200;
/// The most message ids asked of one member and not come yet (`Frame::Ids`): ~2 MB. A room's
/// whole kept history is asked at once when a member comes (5000 cut a big one into rounds
/// 5 minutes apart, review 2026-12-02). Let go of at each resync (ids never answered).
const MAX_ASKED: usize = 50_000;

/// Everyone's "have" is asked again this often (a message sent while a link was not up).
const RESYNC_MS: i64 = 5 * 60_000;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "k", rename_all = "lowercase")]
enum Frame {
    /// `pq`: the post-quantum layer's part (`seal::PqHello`; none from 0.4 and macOS).
    Hello { key: String, name: String, nonce: String, #[serde(default, skip_serializing_if = "Option::is_none")] pq: Option<serde_json::Value> },
    /// `pq`: the layer's part (`seal::PqProof`), when both hellos had one.
    Proof { sig: String, #[serde(default, skip_serializing_if = "Option::is_none")] pq: Option<serde_json::Value> },
    /// A part `i` of `of` of a sealed frame (`seal::Seal::seal_text`; 0.5 on both sides only).
    Sealed { i: usize, of: usize, b: String },
    Msg { m: Message, #[serde(default)] live: bool },
    Ack { id: String },
    /// `reply`: send yours back if they differ (a resync asks for both ways).
    Have { conv: String, days: Vec<DaySum>, #[serde(default)] reply: bool },
    Want { conv: String, day: i64 },
    Ids { conv: String, day: i64, ids: Vec<String> },
    Get { ids: Vec<String> },
    /// A file from byte `offset`, its pieces marked `xfer`.
    /// `rate`: the most bytes a second the asker takes now (0: no limit).
    Fget { file: String, xfer: u64, offset: u64, #[serde(default)] rate: u64 },
    /// The asker's limit for transfer `xfer` changed.
    Frate { xfer: u64, rate: u64 },
    Fstop { xfer: u64 },
    Ferr { xfer: u64, why: String },
    /// A direct connection asked for in a private chat (0.5; older versions ignore it):
    /// `what` is "invite", "answer", "decline" or "cancel"; `id` the invite's; `text` the
    /// connection's invite or answer text. Not kept: it is for now only.
    Direct { what: String, id: String, #[serde(default)] text: String },
}

/// The longest invite or answer text of a direct connection taken from a member.
const MAX_DIRECT_TEXT: usize = 16_000;
const DIRECT_KINDS: [&str; 4] = ["invite", "answer", "decline", "cancel"];

pub(crate) fn frame_fget(file: &str, xfer: u64, offset: u64, rate: u64) -> String {
    frame(&Frame::Fget { file: file.into(), xfer, offset, rate })
}

pub(crate) fn frame_frate(xfer: u64, rate: u64) -> String {
    frame(&Frame::Frate { xfer, rate })
}

pub(crate) fn frame_fstop(xfer: u64) -> String {
    frame(&Frame::Fstop { xfer })
}

pub(crate) fn frame_ferr(xfer: u64, why: &str) -> String {
    frame(&Frame::Ferr { xfer, why: why.into() })
}

/// What `handle` leaves to do once the engine's lock is let go.
enum Later {
    Fget(PeerId, String, String, u64, u64, u64),
    Frate(PeerId, u64, u64),
    Fstop(PeerId, u64),
    Ferr(PeerId, u64, String),
    PeerBack(String),
}

/// A store write `handle` leaves to do once the engine's lock is let go (`Engine::apply`): a
/// write may wait for the disk (a commit's fsync), and every reader of the engine's state (the
/// UI's peers, every link's next frame) waited for it.
enum Write {
    /// A message that passed every check (`live` as it came).
    Add(Message, bool),
    /// An ack from the member whose key is the second.
    Ack(String, String),
    /// The first ML-DSA key seen for the member with the Ed25519 key (`ChatStore::pin_pq`).
    #[cfg(pq)]
    Pin(String, Vec<u8>),
}

/// Idle read-only ways in to the store kept for the next reads (`Engine::read`).
const IDLE_READERS: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A message new here (`live`: just sent; else caught up on). Also our own.
    Message { msg: Message, live: bool },
    /// Our message `id` is now with `count` others.
    Delivered { id: String, count: usize },
    /// A member proved who they are.
    Peer { peer: PeerId, key: String, name: String },
    PeerGone { peer: PeerId },
    /// A file's state here changed (a download's progress, done, failed).
    File { file_id: String, state: FileState },
    /// How far our upload of a file to `peer` got.
    Upload { file_id: String, peer: PeerId, sent: u64, size: u64 },
    /// A member (proven `key`) sent a direct connection's step (`Frame::Direct`).
    Direct { peer: PeerId, key: String, name: String, what: String, id: String, text: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// Nobody it is for is online (the chat keeps no messages for later).
    NobodyOnline,
    TooBig,
    /// Not a chat of this room's or of ours.
    NotAllowed,
    Empty,
    Store(String),
}

struct Peer {
    /// Ours, for them to sign.
    nonce: String,
    /// Theirs, as they said.
    key: Option<String>,
    name: String,
    proven: bool,
    /// Ids we asked them for.
    asked: HashSet<String>,
    /// Live messages from them this second: (second, count).
    rate: (i64, u32),
    /// The post-quantum handshake (`seal`): our one-time keys and hello part, theirs, and the
    /// encapsulation we made to them (its secret, and what we sent).
    #[cfg(pq)]
    pq: PeerPq,
}

#[cfg(pq)]
#[derive(Default)]
struct PeerPq {
    eph: Option<std::sync::Arc<crate::pq::Ephemeral>>,
    mine: Option<crate::seal::PqHello>,
    theirs: Option<crate::seal::PqHello>,
    ss: Option<Vec<u8>>,
}

pub(crate) struct Inner {
    peers: HashMap<PeerId, Peer>,
    last_prune: i64,
    last_resync: i64,
}

type Send = Box<dyn Fn(PeerId, &str) + std::marker::Send + Sync>;
type Events = Arc<dyn Fn(Event) + std::marker::Send + Sync>;
type Now = Box<dyn Fn() -> i64 + std::marker::Send + Sync>;

pub struct Engine {
    me: Identity,
    my_key: String,
    name: Mutex<String>,
    room: String,
    pub(crate) inner: Mutex<Inner>,
    /// The store. Never waited for under `inner` (lock order: `inner`, then `store`), so a
    /// write's disk wait holds up no reader of the engine's state.
    store: Mutex<Box<dyn ChatStore>>,
    /// Read-only ways in that do not wait for `store`'s writes (`ChatStore::reader`; None:
    /// reads go through `store`).
    reader: Option<crate::store::Reader>,
    readers: Mutex<Vec<Box<dyn ChatStore>>>,
    /// Tests only: STREAMER_DEBUG_CHAT_WRITE_UNDER_LOCK: store writes are done under `inner`
    /// and reads go through `store` (the spoiled variant: a slow write holds everything up).
    write_under_lock: bool,
    /// Tests only: STREAMER_DEBUG_CHAT_WRITE_SLOW_MS=<n>: each store write takes n ms longer.
    write_slow: Option<std::time::Duration>,
    pub(crate) send: Send,
    pub(crate) events: Events,
    now: Now,
    pub(crate) files: crate::files::Files,
    /// Tests only: STREAMER_DEBUG_CHAT_NO_SYNC: nothing is caught up on.
    no_sync: bool,
    /// Tests only: STREAMER_DEBUG_CHAT_LEAK_DM: private messages go to everyone and are taken
    /// from anyone (the spoiled variant for the gate).
    leak_dm: bool,
    /// The post-quantum layer of each link (`seal`).
    #[cfg(pq)]
    pub(crate) seal: std::sync::Arc<crate::seal::Seal>,
}

const LINK_CONTEXT: &str = "backseat-chat-link-v1\n";

fn frame(f: &Frame) -> String {
    serde_json::to_string(f).unwrap_or_default()
}

impl Engine {
    /// The chat of room chat `room` (`room_conv`) as `me`/`name`. `send` hands a frame to a
    /// member's link; `events` gets what the UI shows. Prunes what is older than 30 days.
    pub fn new(
        me: Identity,
        name: &str,
        room: String,
        store: Box<dyn ChatStore>,
        send: impl Fn(PeerId, &str) + std::marker::Send + Sync + 'static,
        events: impl Fn(Event) + std::marker::Send + Sync + 'static,
    ) -> Self {
        Self::with_clock(me, name, room, store, send, events, crate::now_ms)
    }

    pub fn with_clock(
        me: Identity,
        name: &str,
        room: String,
        store: Box<dyn ChatStore>,
        send: impl Fn(PeerId, &str) + std::marker::Send + Sync + 'static,
        events: impl Fn(Event) + std::marker::Send + Sync + 'static,
        now: impl Fn() -> i64 + std::marker::Send + Sync + 'static,
    ) -> Self {
        let my_key = me.public();
        let write_under_lock = std::env::var_os("STREAMER_DEBUG_CHAT_WRITE_UNDER_LOCK").is_some();
        let write_slow = std::env::var("STREAMER_DEBUG_CHAT_WRITE_SLOW_MS").ok().and_then(|v| v.parse::<u64>().ok()).map(std::time::Duration::from_millis);
        let reader = if write_under_lock { None } else { store.reader() };
        let e = Self {
            me,
            my_key,
            name: Mutex::new(name.into()),
            room,
            inner: Mutex::new(Inner { peers: HashMap::new(), last_prune: i64::MIN, last_resync: 0 }),
            store: Mutex::new(store),
            reader,
            readers: Mutex::default(),
            write_under_lock,
            write_slow,
            send: Box::new(send),
            events: Arc::new(events),
            files: Default::default(),
            now: Box::new(now),
            no_sync: std::env::var_os("STREAMER_DEBUG_CHAT_NO_SYNC").is_some(),
            leak_dm: std::env::var_os("STREAMER_DEBUG_CHAT_LEAK_DM").is_some(),
            #[cfg(pq)]
            seal: Default::default(),
        };
        e.prune();
        e.inner.lock().unwrap().last_resync = (e.now)();
        e
    }

    /// Reads the store through a read-only way in (never waiting for a write), else through
    /// the store itself. Never call it from inside `write`.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&dyn ChatStore) -> R) -> R {
        if let Some(open) = &self.reader {
            let idle = self.readers.lock().unwrap().pop();
            match idle.map(Ok).unwrap_or_else(|| open()) {
                Ok(r) => {
                    let out = f(&*r);
                    let mut idle = self.readers.lock().unwrap();
                    if idle.len() < IDLE_READERS {
                        idle.push(r);
                    }
                    return out;
                }
                Err(e) => eprintln!("chat: cannot open the store for reading: {e}"),
            }
        }
        f(&**self.store.lock().unwrap())
    }

    /// Writes to the store (never under `inner`, unless the test switch says so).
    pub(crate) fn write<R>(&self, f: impl FnOnce(&mut dyn ChatStore) -> R) -> R {
        let mut s = self.store.lock().unwrap();
        if let Some(d) = self.write_slow {
            std::thread::sleep(d);
        }
        f(&mut **s)
    }

    /// Does `handle`'s store writes; what they bring for the UI goes into `events`.
    fn apply(&self, writes: Vec<Write>, events: &mut Vec<Event>) {
        for w in writes {
            match w {
                Write::Add(m, live) => match self.write(|s| s.add(&m)) {
                    Ok(true) => events.push(Event::Message { msg: m, live }),
                    Ok(false) => {}
                    Err(e) => eprintln!("chat: cannot keep a message: {e}"),
                },
                Write::Ack(id, key) => {
                    let count = self.write(|s| {
                        let mine = s.get(std::slice::from_ref(&id)).ok().and_then(|v| v.into_iter().next()).is_some_and(|m| m.author == self.my_key && self.allowed(&m.conv, &key));
                        (mine && s.ack(&id, &key).is_ok()).then(|| s.acks(&id).unwrap_or(0))
                    });
                    if let Some(count) = count {
                        events.push(Event::Delivered { id, count });
                    }
                }
                #[cfg(pq)]
                Write::Pin(key, pq) => {
                    if let Err(e) = self.write(|s| s.pin_pq(&key, &pq)) {
                        eprintln!("chat: cannot keep a post-quantum key: {e}");
                    }
                }
            }
        }
    }

    pub fn my_key(&self) -> &str {
        &self.my_key
    }

    pub fn room(&self) -> &str {
        &self.room
    }

    pub fn set_name(&self, name: &str) {
        *self.name.lock().unwrap() = name.into();
    }

    /// The members who proved who they are: (peer, key, name).
    pub fn peers(&self) -> Vec<(PeerId, String, String)> {
        let i = self.inner.lock().unwrap();
        let mut v: Vec<_> = i.peers.iter().filter(|(_, p)| p.proven).map(|(id, p)| (*id, p.key.clone().unwrap_or_default(), p.name.clone())).collect();
        v.sort_by_key(|x| x.0);
        v
    }

    /// A chat's messages (see `ChatStore::list`).
    pub fn history(&self, conv: &str, before: Option<i64>, limit: usize) -> Vec<Message> {
        self.read(|s| s.list(conv, before, limit)).unwrap_or_default()
    }

    /// The chats this room's engine may show: the room's and private chats with anyone,
    /// newest first. (Private chats are kept per person, not per room.)
    pub fn history_convs(&self) -> Vec<String> {
        self.read(|s| s.convs()).unwrap_or_default().into_iter().map(|(c, _)| c).filter(|c| *c == self.room || dm_keys(c).is_some_and(|(a, b)| a == self.my_key || b == self.my_key)).collect()
    }

    /// Kept messages that match `q`, newest first.
    pub fn search(&self, q: &crate::Search, limit: usize) -> Vec<Message> {
        self.read(|s| s.search(q, limit)).unwrap_or_default()
    }

    /// How many others have our message `id`.
    pub fn delivered(&self, id: &str) -> usize {
        self.read(|s| s.acks(id)).unwrap_or(0)
    }

    /// Removes messages older than 30 days (at the start and once a day from `tick`).
    pub fn prune(&self) {
        let now = (self.now)();
        let mut i = self.inner.lock().unwrap();
        i.last_prune = now;
        if !self.write_under_lock {
            drop(i);
        }
        match self.write(|s| s.prune(now - KEEP_DAYS * DAY_MS)) {
            Ok(0) => {}
            Ok(n) => eprintln!("chat: {n} messages older than {KEEP_DAYS} days removed"),
            Err(e) => eprintln!("chat: pruning failed: {e}"),
        }
    }

    /// Call now and then (every few seconds): prunes once a day, asks everyone's "have"
    /// again every few minutes.
    pub fn tick(&self) {
        self.files_retry();
        let now = (self.now)();
        let (prune, resync) = {
            let i = self.inner.lock().unwrap();
            (now - i.last_prune >= DAY_MS, now - i.last_resync >= RESYNC_MS)
        };
        if prune {
            self.prune();
        }
        if resync {
            let mut out = vec![];
            {
                let mut i = self.inner.lock().unwrap();
                i.last_resync = now;
                let keys: Vec<(PeerId, String)> = i.peers.iter().filter(|(_, p)| p.proven).filter_map(|(id, p)| Some((*id, p.key.clone()?))).collect();
                for (id, key) in keys {
                    // What was asked and never came (pruned there) is let go of: what is still
                    // missing is asked again now.
                    if let Some(p) = i.peers.get_mut(&id) {
                        p.asked.clear();
                    }
                    self.haves(id, &key, now, true, &mut out);
                }
            }
            self.flush(out, vec![]);
        }
    }

    /// The link with `peer` opened: say who we are.
    pub fn link_open(&self, peer: PeerId) {
        let mut out = vec![];
        {
            let mut i = self.inner.lock().unwrap();
            self.ensure_peer(&mut i, peer, &mut out);
        }
        self.flush(out, vec![]);
    }

    /// Our name in this chat.
    pub fn my_name(&self) -> String {
        self.name.lock().unwrap().clone()
    }

    /// Sends a direct connection's step (`Frame::Direct`) to the member whose proven key is
    /// `key`; false when nobody with it is here.
    pub fn send_direct(&self, key: &str, what: &str, id: &str, text: &str) -> bool {
        let peer = {
            let i = self.inner.lock().unwrap();
            i.peers.iter().find(|(_, p)| p.proven && p.key.as_deref() == Some(key)).map(|(id, _)| *id)
        };
        let Some(peer) = peer else { return false };
        self.send_frame(peer, &frame(&Frame::Direct { what: what.into(), id: id.into(), text: text.into() }));
        true
    }

    /// The link with `peer` closed (they left, or it is made anew).
    pub fn link_closed(&self, peer: PeerId) {
        let gone = self.inner.lock().unwrap().peers.remove(&peer).is_some_and(|p| p.proven);
        #[cfg(pq)]
        self.seal.clear(peer);
        self.files_link_closed(peer);
        if gone {
            (self.events)(Event::PeerGone { peer });
        }
    }

    fn ensure_peer(&self, i: &mut Inner, peer: PeerId, out: &mut Vec<(PeerId, String)>) {
        if i.peers.contains_key(&peer) {
            return;
        }
        let nonce = random_hex(16);
        #[cfg(pq)]
        let pq = self.pq_hello();
        #[cfg(pq)]
        let pq_part = pq.as_ref().and_then(|(_, h)| serde_json::to_value(h).ok());
        #[cfg(not(pq))]
        let pq_part = None;
        out.push((peer, frame(&Frame::Hello { key: self.my_key.clone(), name: self.name.lock().unwrap().clone(), nonce: nonce.clone(), pq: pq_part })));
        i.peers.insert(
            peer,
            Peer {
                nonce,
                key: None,
                name: String::new(),
                proven: false,
                asked: HashSet::new(),
                rate: (0, 0),
                #[cfg(pq)]
                pq: match pq {
                    Some((eph, h)) => PeerPq { eph: Some(eph), mine: Some(h), ..Default::default() },
                    None => PeerPq::default(),
                },
            },
        );
    }

    /// Sends `text` to `peer`: sealed once the link has the post-quantum layer.
    pub(crate) fn send_frame(&self, peer: PeerId, text: &str) {
        #[cfg(pq)]
        for f in self.seal.seal_text(peer, text) {
            (self.send)(peer, &f);
        }
        #[cfg(not(pq))]
        (self.send)(peer, text);
    }

    /// Our hello's post-quantum part, with the one-time keys it is for (None: no ML-DSA key).
    #[cfg(pq)]
    fn pq_hello(&self) -> Option<(std::sync::Arc<crate::pq::Ephemeral>, crate::seal::PqHello)> {
        if std::env::var_os("STREAMER_DEBUG_CHAT_NO_PQ").is_some() {
            return None;
        }
        let (id, bind) = (self.me.pq_public()?, self.me.pq_binding()?);
        let eph = crate::pq::Ephemeral::generate().map_err(|e| eprintln!("chat: no post-quantum keys: {e}")).ok()?;
        let (x, kem) = eph.publics().ok()?;
        Some((std::sync::Arc::new(eph), crate::seal::PqHello { x: crate::seal::b64(&x), kem: crate::seal::b64(&kem), id: crate::seal::b64(&id), bind }))
    }

    /// Their hello's post-quantum part: kept when its binding holds; our proof's part (an
    /// encapsulation to their one-time key and our ML-DSA signature over the transcript) when
    /// both have the layer.
    #[cfg(pq)]
    fn pq_on_hello(&self, p: &mut Peer, key: &str, nonce: &str, pq: Option<serde_json::Value>) -> Option<serde_json::Value> {
        use crate::seal::{b64, transcript, PqHello, PqProof};
        let theirs = pq.and_then(|v| serde_json::from_value::<PqHello>(v).ok()).filter(|h| h.bytes().is_some_and(|(_, _, id)| crate::model::verify_pq_binding(key, &id, &h.bind)));
        p.pq.theirs = theirs.clone();
        p.pq.ss = None;
        let (theirs, mine) = (theirs?, p.pq.mine.clone()?);
        let (_, kem, _) = theirs.bytes()?;
        let (ct, ss) = crate::pq::encapsulate(&kem).map_err(|e| eprintln!("chat: {e}")).ok()?;
        let sig = self.me.pq_sign(&transcript(&self.my_key, key, &mine, &theirs, &ct, nonce))?;
        p.pq.ss = Some(ss);
        serde_json::to_value(PqProof { ct: b64(&ct), sig: b64(&sig) }).ok()
    }

    /// Their proof's post-quantum part: with their ML-DSA signature good (and their key the one
    /// first seen for them), the link's keys from both handshakes; sealed from here on.
    #[cfg(pq)]
    fn pq_on_proof(&self, peer: PeerId, p: &mut Peer, key: &str, pq: Option<&serde_json::Value>, writes: &mut Vec<Write>) {
        use crate::seal::{derive, transcript, unb64, PqProof};
        let pinned = self.read(|s| s.pinned_pq(key)).ok().flatten();
        let Some(theirs) = p.pq.theirs.clone() else {
            if pinned.is_some() {
                eprintln!("chat: {peer} has no post-quantum layer now (it had one): the link goes without it");
            }
            return;
        };
        let (Some(mine), Some(eph), Some(my_ss)) = (p.pq.mine.clone(), p.pq.eph.clone(), p.pq.ss.clone()) else { return };
        let Some((ct, sig)) = pq.and_then(|v| serde_json::from_value::<PqProof>(v.clone()).ok()).and_then(|q| Some((unb64(&q.ct)?, unb64(&q.sig)?))) else {
            eprintln!("chat: {peer} sent no post-quantum proof: the link goes without the layer");
            return;
        };
        let Some((x, _, id)) = theirs.bytes() else { return };
        if pinned.as_ref().is_some_and(|k| *k != id) {
            eprintln!("chat: {peer}'s post-quantum key is not the one seen before: the link goes without the layer");
            return;
        }
        if !crate::pq::verify(&id, &transcript(key, &self.my_key, &theirs, &mine, &ct, &p.nonce), &sig) {
            eprintln!("chat: {peer}'s post-quantum proof does not hold: the link goes without the layer");
            return;
        }
        let (Ok(x_ss), Ok(their_ss)) = (eph.agree(&x), eph.decapsulate(&ct)) else { return };
        let me_lo = self.my_key.as_str() < key;
        let keys = if me_lo { derive(&x_ss, &my_ss, &their_ss, &mine, &theirs, true) } else { derive(&x_ss, &their_ss, &my_ss, &theirs, &mine, false) };
        if pinned.is_none() {
            writes.push(Write::Pin(key.to_string(), id));
        }
        self.seal.set(peer, keys);
        eprintln!("chat: link with {peer} sealed (post-quantum)");
    }

    fn flush(&self, out: Vec<(PeerId, String)>, events: Vec<Event>) {
        for (p, f) in out {
            self.send_frame(p, &f);
        }
        for e in events {
            (self.events)(e);
        }
    }

    pub(crate) fn allowed_conv(&self, conv: &str, key: &str) -> bool {
        self.allowed(conv, key)
    }

    /// May the link with a member whose key is `key` carry chat `conv`?
    fn allowed(&self, conv: &str, key: &str) -> bool {
        conv == self.room || conv == dm_conv(&self.my_key, key) || (self.leak_dm && dm_keys(conv).is_some())
    }

    fn haves(&self, peer: PeerId, key: &str, now: i64, reply: bool, out: &mut Vec<(PeerId, String)>) {
        if self.no_sync {
            return;
        }
        let since = now.div_euclid(DAY_MS) - KEEP_DAYS;
        for conv in [self.room.clone(), dm_conv(&self.my_key, key)] {
            let days = self.read(|s| s.days(&conv, since)).unwrap_or_default();
            out.push((peer, frame(&Frame::Have { conv, days, reply })));
        }
    }

    /// Sends a new message to chat `conv` (the room's, or a private one with a member).
    pub fn send(&self, conv: &str, text: &str, reply_to: Option<String>) -> Result<Message, SendError> {
        self.send_with(conv, text, reply_to, vec![])
    }

    /// `send` with link previews (`Embed`, made by the caller).
    pub fn send_with(&self, conv: &str, text: &str, reply_to: Option<String>, embeds: Vec<crate::model::Embed>) -> Result<Message, SendError> {
        self.send_full(conv, text, reply_to, embeds, vec![])
    }

    /// `send_with` and file references (`share` makes them).
    pub(crate) fn send_full(&self, conv: &str, text: &str, reply_to: Option<String>, embeds: Vec<crate::model::Embed>, files: Vec<crate::model::FileRef>) -> Result<Message, SendError> {
        if text.trim().is_empty() && files.is_empty() {
            return Err(SendError::Empty);
        }
        if text.len() > MAX_TEXT {
            return Err(SendError::TooBig);
        }
        let other = if conv == self.room {
            None
        } else {
            match dm_keys(conv) {
                Some((a, b)) if a == self.my_key || b == self.my_key => Some(if a == self.my_key { b.to_string() } else { a.to_string() }),
                _ => return Err(SendError::NotAllowed),
            }
        };
        let now = (self.now)();
        let mut msg = self.me.write_with(conv, &self.name.lock().unwrap(), now, text, reply_to, embeds);
        if !files.is_empty() {
            msg = self.me.write_files(msg, files);
        }
        if msg.verify().is_err() {
            return Err(SendError::TooBig);
        }
        let f = frame(&Frame::Msg { m: msg.clone(), live: true });
        if f.len() > MAX_FRAME {
            return Err(SendError::TooBig);
        }
        let to = |i: &Inner| -> Vec<PeerId> { i.peers.iter().filter(|(_, p)| p.proven && (other.is_none() || self.leak_dm || p.key == other)).map(|(id, _)| *id).collect() };
        let to: Vec<PeerId> = if self.write_under_lock {
            let i = self.inner.lock().unwrap();
            let to = to(&i);
            if to.is_empty() {
                return Err(SendError::NobodyOnline);
            }
            self.write(|s| s.add(&msg)).map_err(SendError::Store)?;
            to
        } else {
            // Kept before it goes out (an ack finds it), out of the lock; who gets it is taken
            // after that: one proven meanwhile either is among them or its catch-up (`haves`,
            // read after its proof) already has it.
            if to(&self.inner.lock().unwrap()).is_empty() {
                return Err(SendError::NobodyOnline);
            }
            self.write(|s| s.add(&msg)).map_err(SendError::Store)?;
            to(&self.inner.lock().unwrap())
        };
        self.flush(to.into_iter().map(|p| (p, f.clone())).collect(), vec![Event::Message { msg: msg.clone(), live: true }]);
        Ok(msg)
    }

    /// A frame from `peer`'s link. Anything that is not a chat frame is ignored.
    pub fn on_frame(&self, peer: PeerId, text: &str) {
        if text.len() > MAX_FRAME + 4096 {
            return;
        }
        let Ok(f) = serde_json::from_str::<Frame>(text) else { return };
        // A sealed frame's part: the frame once its last part came and it opened.
        if let Frame::Sealed { i, of, b } = &f {
            #[cfg(pq)]
            if let Some(f) = self.seal.open_text(peer, *i, *of, b).and_then(|t| serde_json::from_str::<Frame>(&t).ok()) {
                // Opened: handled as it is (never a sealed frame inside a sealed one).
                if !matches!(f, Frame::Sealed { .. }) {
                    self.on_opened(peer, f);
                }
            }
            #[cfg(not(pq))]
            let _ = (i, of, b);
            return;
        }
        // Sealed links take nothing else unsealed but a hello and a proof.
        #[cfg(pq)]
        if !matches!(f, Frame::Hello { .. } | Frame::Proof { .. }) && self.seal.sealed(peer) {
            return;
        }
        self.on_opened(peer, f);
    }

    /// A frame as it came (unsealed links) or opened (sealed ones).
    fn on_opened(&self, peer: PeerId, f: Frame) {
        let now = (self.now)();
        let (mut out, mut events, mut later, mut writes) = (vec![], vec![], vec![], vec![]);
        {
            let mut i = self.inner.lock().unwrap();
            self.ensure_peer(&mut i, peer, &mut out);
            self.handle(&mut i, peer, f, now, &mut out, &mut events, &mut later, &mut writes);
            if self.write_under_lock {
                self.apply(std::mem::take(&mut writes), &mut events);
            }
        }
        // Out of the lock, but before the frames and events go out, as it was under it: an ack
        // goes once the message is kept, the UI is told of what it can read already, and this
        // link's next frame (on this same thread) sees it.
        self.apply(writes, &mut events);
        self.flush(out, events);
        for l in later {
            match l {
                Later::Fget(p, key, file, xfer, offset, rate) => self.on_fget(p, &key, &file, xfer, offset, rate),
                Later::Frate(p, xfer, rate) => self.on_frate(p, xfer, rate),
                Later::Fstop(p, xfer) => self.on_fstop(p, xfer),
                Later::Ferr(p, xfer, why) => self.on_ferr(p, xfer, &why),
                Later::PeerBack(key) => self.files_peer_back(&key),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle(&self, i: &mut Inner, peer: PeerId, f: Frame, now: i64, out: &mut Vec<(PeerId, String)>, events: &mut Vec<Event>, later: &mut Vec<Later>, writes: &mut Vec<Write>) {
        let p = i.peers.get_mut(&peer).expect("ensured");
        if let Frame::Hello { key, name, nonce, pq } = f {
            if key.len() != 64 || nonce.len() > 64 || key == self.my_key {
                return;
            }
            // A hello again (the link made anew): unsealed until a new handshake.
            #[cfg(pq)]
            self.seal.clear(peer);
            #[cfg(pq)]
            let proof_pq = self.pq_on_hello(p, &key, &nonce, pq);
            #[cfg(not(pq))]
            let proof_pq = {
                let _ = pq;
                None
            };
            p.key = Some(key);
            p.name = name.chars().take(crate::model::MAX_NAME).collect();
            p.proven = false;
            let sig = self.me.sign(format!("{LINK_CONTEXT}{nonce}\n{}", self.my_key).as_bytes());
            out.push((peer, frame(&Frame::Proof { sig, pq: proof_pq })));
            return;
        }
        if let Frame::Proof { sig, pq } = &f {
            let Some(key) = p.key.clone() else { return };
            if p.proven || !verify_sig(&key, format!("{LINK_CONTEXT}{}\n{key}", p.nonce).as_bytes(), sig) {
                if !p.proven {
                    eprintln!("chat: {peer} did not prove its key; ignored");
                }
                return;
            }
            p.proven = true;
            // The post-quantum layer: sealed from here on when both sides have it and it holds.
            #[cfg(pq)]
            self.pq_on_proof(peer, p, &key, pq.as_ref(), writes);
            #[cfg(not(pq))]
            let _ = pq;
            events.push(Event::Peer { peer, key: key.clone(), name: p.name.clone() });
            later.push(Later::PeerBack(key.clone()));
            self.haves(peer, &key, now, false, out);
            return;
        }
        if !p.proven {
            return;
        }
        let key = p.key.clone().unwrap_or_default();
        match f {
            Frame::Direct { what, id, text } => {
                if DIRECT_KINDS.contains(&what.as_str()) && !id.is_empty() && id.len() <= 32 && text.len() <= MAX_DIRECT_TEXT {
                    events.push(Event::Direct { peer, key, name: p.name.clone(), what, id, text });
                }
            }
            Frame::Msg { m, live } => {
                if live {
                    let sec = now.div_euclid(1000);
                    if p.rate.0 != sec {
                        p.rate = (sec, 0);
                    }
                    p.rate.1 += 1;
                    if p.rate.1 > LIVE_PER_SEC || m.author != key {
                        return;
                    }
                } else if !p.asked.remove(&m.id) {
                    return;
                }
                if !self.allowed(&m.conv, &key) || m.ts < now - KEEP_DAYS * DAY_MS || m.ts > now + AHEAD_MS {
                    return;
                }
                if let Err(e) = m.verify() {
                    eprintln!("chat: a message from {peer} refused: {e}");
                    return;
                }
                if live {
                    out.push((peer, frame(&Frame::Ack { id: m.id.clone() })));
                }
                // Kept (and told) in `apply`, out of the lock. Two members' copies of one
                // message: the store keeps one (INSERT OR IGNORE), told once.
                writes.push(Write::Add(m, live));
            }
            Frame::Ack { id } => writes.push(Write::Ack(id, key)),
            Frame::Have { conv, days, reply } => {
                if self.no_sync || !self.allowed(&conv, &key) {
                    return;
                }
                let since = now.div_euclid(DAY_MS) - KEEP_DAYS;
                let mine: HashMap<i64, DaySum> = self.read(|s| s.days(&conv, since)).unwrap_or_default().into_iter().map(|d| (d.day, d)).collect();
                let theirs: Vec<&DaySum> = days.iter().filter(|d| d.day >= since && d.count > 0).take(KEEP_DAYS as usize + 2).collect();
                for d in &theirs {
                    if mine.get(&d.day) != Some(*d) {
                        out.push((peer, frame(&Frame::Want { conv: conv.clone(), day: d.day })));
                    }
                }
                // They may lack something of ours: they fetch it on our "have".
                if reply && (theirs.len() != mine.len() || theirs.iter().any(|d| mine.get(&d.day) != Some(*d))) {
                    let days = mine.into_values().collect();
                    out.push((peer, frame(&Frame::Have { conv, days, reply: false })));
                }
            }
            Frame::Want { conv, day } => {
                if !self.allowed(&conv, &key) {
                    return;
                }
                let ids = self.read(|s| s.ids_on(&conv, day)).unwrap_or_default();
                for chunk in ids.chunks(IDS_PER_FRAME) {
                    out.push((peer, frame(&Frame::Ids { conv: conv.clone(), day, ids: chunk.to_vec() })));
                }
            }
            Frame::Ids { conv, day, ids } => {
                if !self.allowed(&conv, &key) {
                    return;
                }
                let have: HashSet<String> = self.read(|s| s.ids_on(&conv, day)).unwrap_or_default().into_iter().collect();
                let missing: Vec<String> = ids.into_iter().filter(|id| id.len() == 32 && !have.contains(id)).take(IDS_PER_FRAME).collect();
                let p = i.peers.get_mut(&peer).expect("ensured");
                // Bounded: a member could send "ids" frames without end, each adding up to a
                // thousand made-up ids here (review 2026-12-02).
                // At the bound nothing more is asked now (the rest at the next resync); never
                // cleared here, or what was asked and is on its way was refused as unasked.
                if p.asked.len() >= MAX_ASKED {
                    return;
                }
                for chunk in missing.chunks(GET_PER_FRAME) {
                    p.asked.extend(chunk.iter().cloned());
                    out.push((peer, frame(&Frame::Get { ids: chunk.to_vec() })));
                }
            }
            Frame::Get { ids } => {
                for m in self.read(|s| s.get(&ids[..ids.len().min(GET_PER_FRAME)])).unwrap_or_default() {
                    if self.allowed(&m.conv, &key) {
                        out.push((peer, frame(&Frame::Msg { m, live: false })));
                    }
                }
            }
            Frame::Fget { file, xfer, offset, rate } => later.push(Later::Fget(peer, key, file, xfer, offset, rate)),
            Frame::Frate { xfer, rate } => later.push(Later::Frate(peer, xfer, rate)),
            Frame::Fstop { xfer } => later.push(Later::Fstop(peer, xfer)),
            Frame::Ferr { xfer, why } => later.push(Later::Ferr(peer, xfer, why)),
            Frame::Hello { .. } | Frame::Proof { .. } | Frame::Sealed { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::room_conv;
    use crate::store::SqliteStore;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    /// Engines on an in-memory network: frames queue up and are delivered by `pump`.
    struct Net {
        queue: Arc<Mutex<VecDeque<(PeerId, PeerId, String)>>>,
        engines: HashMap<PeerId, Arc<Engine>>,
        events: HashMap<PeerId, Arc<Mutex<Vec<Event>>>>,
        links: HashSet<(PeerId, PeerId)>,
        clock: Arc<AtomicI64>,
    }

    impl Net {
        fn new() -> Self {
            Self { queue: Arc::default(), engines: HashMap::new(), events: HashMap::new(), links: HashSet::new(), clock: Arc::new(AtomicI64::new(20_000 * DAY_MS + 3_600_000)) }
        }

        fn add(&mut self, id: PeerId, name: &str, room: &str, store: SqliteStore, me: Identity) {
            let (q, ev, clock) = (self.queue.clone(), Arc::new(Mutex::new(vec![])), self.clock.clone());
            let ev2 = ev.clone();
            let e = Engine::with_clock(me, name, room_conv(room), Box::new(store), move |to, f| q.lock().unwrap().push_back((id, to, f.to_string())), move |e| ev2.lock().unwrap().push(e), move || clock.load(Ordering::SeqCst));
            self.engines.insert(id, Arc::new(e));
            self.events.insert(id, ev);
        }

        fn link(&mut self, a: PeerId, b: PeerId) {
            self.links.insert((a.min(b), a.max(b)));
            self.engines[&a].link_open(b);
            self.engines[&b].link_open(a);
            self.pump();
        }

        fn unlink(&mut self, a: PeerId, b: PeerId) {
            self.links.remove(&(a.min(b), a.max(b)));
            self.engines[&a].link_closed(b);
            self.engines[&b].link_closed(a);
        }

        fn pump(&self) {
            loop {
                let next = self.queue.lock().unwrap().pop_front();
                let Some((from, to, f)) = next else { break };
                if self.links.contains(&(from.min(to), from.max(to))) {
                    self.engines[&to].on_frame(from, &f);
                }
            }
        }

        fn texts(&self, id: PeerId, conv: &str) -> Vec<String> {
            self.engines[&id].history(conv, None, 1000).into_iter().map(|m| m.text).collect()
        }
    }

    fn ids() -> (Identity, Identity, Identity) {
        (Identity::generate(), Identity::generate(), Identity::generate())
    }

    /// An identity with its ML-DSA key (as one made by the app on Windows).
    #[cfg(pq)]
    fn pq_id() -> Identity {
        let p = std::env::temp_dir().join(format!("chat-eng-pq-{}", random_hex(6))).join("chat.key");
        Identity::load_or_create(&p).unwrap()
    }

    /// Two members with the layer: after the handshake the link is sealed both ways and what goes
    /// on the wire shows no text; a member without it (0.4) still talks, unsealed.
    #[cfg(pq)]
    #[test]
    fn pq_link_sealed_and_old_members_still_talk() {
        let mut n = Net::new();
        let (a, b, c) = (pq_id(), pq_id(), Identity::generate());
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.add(3, "C", "r", SqliteStore::memory().unwrap(), c);
        let room = room_conv("r");
        n.link(1, 2);
        n.link(1, 3);
        assert!(n.engines[&1].seal.sealed(2) && n.engines[&2].seal.sealed(1), "sealed both ways");
        assert!(!n.engines[&1].seal.sealed(3) && !n.engines[&3].seal.sealed(1), "a member without the layer: unsealed");
        assert_eq!(n.engines[&1].peers().len(), 2);
        n.engines[&1].send(&room, "a secret plan", None).unwrap();
        let wire: Vec<(PeerId, PeerId, String)> = n.queue.lock().unwrap().iter().cloned().collect();
        let to_b: Vec<&String> = wire.iter().filter(|(f, t, _)| *f == 1 && *t == 2).map(|(_, _, s)| s).collect();
        assert!(!to_b.is_empty() && to_b.iter().all(|s| s.contains("\"k\":\"sealed\"") && !s.contains("secret")), "to B only sealed: {to_b:?}");
        assert!(wire.iter().any(|(f, t, s)| *f == 1 && *t == 3 && s.contains("a secret plan")), "to C as before");
        n.pump();
        assert_eq!(n.texts(2, &room), ["a secret plan"]);
        assert_eq!(n.texts(3, &room), ["a secret plan"]);
        // B answers through the sealed link; it is acked back.
        n.engines[&2].send(&room, "got it", None).unwrap();
        n.pump();
        assert!(n.texts(1, &room).contains(&"got it".to_string()));
    }

    /// The ML-DSA key first seen for a member is kept: a later link where that member shows
    /// another one (bound to the same Ed25519 key) is not sealed.
    #[cfg(pq)]
    #[test]
    fn pq_key_changed_is_not_sealed() {
        let dir = std::env::temp_dir().join(format!("chat-eng-pin-{}", random_hex(6)));
        let kp = dir.join("chat.key");
        let b = Identity::load_or_create(&kp).unwrap();
        let mut n = Net::new();
        let store_a = std::env::temp_dir().join(format!("chat-eng-pin-a-{}.db", random_hex(4)));
        n.add(1, "A", "r", SqliteStore::open(&store_a).unwrap(), pq_id());
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.link(1, 2);
        assert!(n.engines[&1].seal.sealed(2), "sealed the first time");
        n.unlink(1, 2);
        // B's ML-DSA key made anew (the file lost), the Ed25519 key the same.
        std::fs::remove_file(crate::model::pq_path(&kp)).unwrap();
        let b2 = Identity::load_or_create(&kp).unwrap();
        let a_again = n.engines[&1].clone();
        n.engines.insert(2, Arc::new(Engine::with_clock(b2, "B", room_conv("r"), Box::new(SqliteStore::memory().unwrap()), { let q = n.queue.clone(); move |to, f| q.lock().unwrap().push_back((2, to, f.to_string())) }, |_| {}, { let c = n.clock.clone(); move || c.load(Ordering::SeqCst) })));
        n.engines.insert(1, a_again);
        n.link(1, 2);
        assert_eq!(n.engines[&1].peers().len(), 1, "still proven by Ed25519");
        assert!(!n.engines[&1].seal.sealed(2), "not sealed with another ML-DSA key");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_delivery_acks_and_offline_refusal() {
        let mut n = Net::new();
        let (a, b, c) = ids();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.add(3, "C", "r", SqliteStore::memory().unwrap(), c);
        let room = room_conv("r");
        assert_eq!(n.engines[&1].send(&room, "alone", None), Err(SendError::NobodyOnline));
        n.link(1, 2);
        n.link(1, 3);
        n.link(2, 3);
        assert_eq!(n.engines[&1].peers().len(), 2);
        let m = n.engines[&1].send(&room, "hi all", None).unwrap();
        n.pump();
        assert_eq!(n.texts(2, &room), ["hi all"]);
        assert_eq!(n.texts(3, &room), ["hi all"]);
        assert_eq!(n.engines[&1].delivered(&m.id), 2);
        assert!(n.events[&1].lock().unwrap().contains(&Event::Delivered { id: m.id.clone(), count: 2 }));
        assert_eq!(n.engines[&1].send(&room, "   ", None), Err(SendError::Empty));
        assert_eq!(n.engines[&1].send(&room, &"x".repeat(MAX_TEXT + 1), None), Err(SendError::TooBig));
        assert_eq!(n.engines[&1].send("room:other", "x", None), Err(SendError::NotAllowed));
    }

    #[test]
    fn offline_member_catches_up_but_not_on_others_private_chat() {
        let mut n = Net::new();
        let (a, b, c) = ids();
        let (ka, kb) = (a.public(), b.public());
        let cpath = std::env::temp_dir().join(format!("chat-eng-{}.db", random_hex(4)));
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.add(3, "C", "r", SqliteStore::open(&cpath).unwrap(), c);
        let room = room_conv("r");
        n.link(1, 2);
        n.link(1, 3);
        n.link(2, 3);
        n.engines[&1].send(&room, "one", None).unwrap();
        n.pump();
        // C goes away; A and B talk, also privately.
        n.unlink(1, 3);
        n.unlink(2, 3);
        n.clock.fetch_add(DAY_MS, Ordering::SeqCst);
        n.engines[&1].send(&room, "two", None).unwrap();
        n.clock.fetch_add(1, Ordering::SeqCst);
        n.engines[&2].send(&room, "three", None).unwrap();
        let dm = dm_conv(&ka, &kb);
        n.engines[&1].send(&dm, "secret", None).unwrap();
        n.pump();
        assert_eq!(n.texts(2, &dm), ["secret"]);
        // C back, with B only: gets both days, not the private chat.
        n.link(2, 3);
        assert_eq!(n.texts(3, &room), ["one", "two", "three"]);
        assert!(n.texts(3, &dm).is_empty());
        // A's private message came to C by no way; B never hands it out.
        let caught: Vec<bool> = n.events[&3].lock().unwrap().iter().filter_map(|e| if let Event::Message { live, .. } = e { Some(*live) } else { None }).collect();
        assert_eq!(caught, [true, false, false], "one live, two caught up");
        // Nothing older than 30 days stays, and none comes back by sync.
        n.clock.fetch_add(31 * DAY_MS, Ordering::SeqCst);
        for e in n.engines.values() {
            e.prune();
        }
        assert!(n.texts(3, &room).is_empty());
        drop(n);
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", cpath.display()));
        }
    }

    #[test]
    fn private_chat_goes_only_to_its_member() {
        let mut n = Net::new();
        let (a, b, c) = ids();
        let (ka, kb) = (a.public(), b.public());
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.add(3, "C", "r", SqliteStore::memory().unwrap(), c);
        let dm = dm_conv(&ka, &kb);
        n.link(1, 3);
        assert_eq!(n.engines[&1].send(&dm, "for B", None), Err(SendError::NobodyOnline), "B is not online");
        n.link(1, 2);
        n.link(2, 3);
        n.engines[&1].send(&dm, "for B", None).unwrap();
        n.pump();
        assert_eq!(n.texts(2, &dm), ["for B"]);
        assert!(n.texts(3, &dm).is_empty());
    }

    #[test]
    fn forged_and_unasked_messages_are_refused() {
        let mut n = Net::new();
        let (a, b, c) = ids();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        let room = room_conv("r");
        n.link(1, 2);
        let now = n.clock.load(Ordering::SeqCst);
        // From A's link, a live message by C (not A): refused.
        let by_c = c.write(&room, "C", now, "not from A", None, vec![]);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: by_c.clone(), live: true }));
        // Unasked "synced" message: refused.
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: by_c, live: false }));
        // Changed text under A's signature: refused.
        let mut forged = n.engines[&1].me.write(&room, "A", now, "real", None, vec![]);
        forged.text = "fake".into();
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: forged, live: true }));
        // Another room's message: refused.
        let other = n.engines[&1].me.write(&room_conv("q"), "A", now, "elsewhere", None, vec![]);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: other, live: true }));
        // Older than kept: refused.
        let old = n.engines[&1].me.write(&room, "A", now - 31 * DAY_MS, "old", None, vec![]);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: old, live: true }));
        assert!(n.texts(2, &room).is_empty());
        assert!(n.engines[&2].history(&room_conv("q"), None, 10).is_empty());
    }

    #[test]
    fn unproven_link_carries_nothing() {
        let mut n = Net::new();
        let (a, b, _) = ids();
        let ka = a.public();
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.links.insert((1, 2));
        // Someone says they are A (A's key) but cannot sign for it.
        n.engines[&2].on_frame(1, &frame(&Frame::Hello { key: ka, name: "A".into(), nonce: "n".into(), pq: None }));
        n.engines[&2].on_frame(1, &frame(&Frame::Proof { sig: Identity::generate().sign(b"whatever"), pq: None }));
        let now = n.clock.load(Ordering::SeqCst);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: a.write(&room_conv("r"), "A", now, "x", None, vec![]), live: true }));
        assert!(n.engines[&2].peers().is_empty());
        assert!(n.texts(2, &room_conv("r")).is_empty());
    }

    #[test]
    fn live_flood_is_cut() {
        let mut n = Net::new();
        let (a, b, _) = ids();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.link(1, 2);
        for k in 0..50 {
            n.engines[&1].send(&room_conv("r"), &format!("{k}"), None).unwrap();
        }
        n.pump();
        assert_eq!(n.texts(2, &room_conv("r")).len(), LIVE_PER_SEC as usize);
        // What was cut comes by the next sync.
        n.clock.fetch_add(RESYNC_MS, Ordering::SeqCst);
        n.engines[&2].tick();
        n.pump();
        assert_eq!(n.texts(2, &room_conv("r")).len(), 50);
    }

    /// While a link's thread keeps a message (a store write slowed to 600 ms, as a slow disk's
    /// fsync), the UI's reads (peers, history, chats) wait for nothing; the message is kept and
    /// told once, then read back. `under_lock`: the old way (STREAMER_DEBUG_CHAT_WRITE_UNDER_LOCK):
    /// every read waits for the write. Returns the slowest of the reads.
    fn reads_during_a_slow_write(under_lock: bool) -> Duration {
        let mut n = Net::new();
        let (a, b, _) = ids();
        let path = std::env::temp_dir().join(format!("chat-slow-{}.db", random_hex(4)));
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::open(&path).unwrap(), b);
        n.link(1, 2);
        {
            let e = Arc::get_mut(n.engines.get_mut(&2).unwrap()).unwrap();
            e.write_slow = Some(Duration::from_millis(600));
            if under_lock {
                e.write_under_lock = true;
                e.reader = None;
            }
        }
        let room = room_conv("r");
        n.engines[&1].send(&room, "slow", None).unwrap();
        let (from, to, f) = n.queue.lock().unwrap().pop_front().unwrap();
        assert_eq!((from, to), (1, 2));
        let e2 = n.engines[&2].clone();
        let t = std::thread::spawn(move || e2.on_frame(from, &f));
        std::thread::sleep(Duration::from_millis(100));
        let mut worst = Duration::ZERO;
        let e2 = &n.engines[&2];
        let t0 = Instant::now();
        assert_eq!(e2.peers().len(), 1);
        worst = worst.max(t0.elapsed());
        let t0 = Instant::now();
        let _ = e2.history(&room, None, 100);
        worst = worst.max(t0.elapsed());
        let t0 = Instant::now();
        let _ = e2.history_convs();
        worst = worst.max(t0.elapsed());
        let t0 = Instant::now();
        let _ = e2.search(&crate::Search { text: "slow".into(), ..Default::default() }, 10);
        worst = worst.max(t0.elapsed());
        t.join().unwrap();
        // Kept and told once, the ack went out after it.
        assert_eq!(n.texts(2, &room), ["slow"]);
        let told = n.events[&2].lock().unwrap().iter().filter(|e| matches!(e, Event::Message { msg, .. } if msg.text == "slow")).count();
        assert_eq!(told, 1);
        n.pump();
        assert!(n.events[&1].lock().unwrap().iter().any(|e| matches!(e, Event::Delivered { count: 1, .. })));
        drop(n);
        for x in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{x}", path.display()));
        }
        worst
    }

    use std::time::{Duration, Instant};

    #[test]
    fn reads_do_not_wait_for_a_store_write() {
        let fixed = reads_during_a_slow_write(false);
        let old = reads_during_a_slow_write(true);
        eprintln!("slowest read during a 600 ms write: {} ms (the old way: {} ms)", fixed.as_millis(), old.as_millis());
        assert!(fixed < Duration::from_millis(150), "{fixed:?}");
        assert!(old >= Duration::from_millis(300), "{old:?}");
    }
}
