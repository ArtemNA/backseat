//! Notifications for a member whose phone has the web app closed. Only the member's own members
//! know where to send them: the phone tells each one (over the sealed link, `Frame::Push`) its
//! address at its browser's push service and a secret for the two. Who writes a message sends
//! the notification: the server and the push service see neither its text nor whose it is.
//!
//! Whether to send is the sender's to decide, as an iPhone must show every one that comes: not
//! while a device with the member's key has them at it (`Frame::Here`) and has the message.
//! Several in a row go as one.
//!
//! The engine makes the notification (`Job`); the request to the service is the app's
//! (`webpush`) or the page's (web/src/push.js).

use crate::engine::Engine;
use crate::model::{dm_conv, dm_keys, Message};
use crate::{DAY_MS, KEEP_DAYS};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Notifications to one phone are at least this far apart; what comes meanwhile is in the next.
const GATHER_MS: i64 = 10_000;
/// A message to someone who is here is looked at again after this: not acked, it is pushed.
const ACK_MS: i64 = 8_000;
/// The first wait after the service did not take one; twice as long each time, to `RETRY_MAX_MS`.
const RETRY_MS: i64 = 30_000;
const RETRY_MAX_MS: i64 = 10 * 60_000;
const TRIES: u32 = 8;
/// A request nobody said the end of counts as failed.
const LOST_MS: i64 = 60_000;
/// The same event (a stream, the first one in voice) is not told more often than this.
const EVENT_MS: i64 = 5 * 60_000;
/// How long the service keeps one for a phone that is off: messages, events.
const MESSAGE_TTL_S: u32 = 7 * 86_400;
const EVENT_TTL_S: u32 = 10 * 60;
/// What waits for one phone at most, and goes in one notification.
const MAX_WAITING: usize = 100;
const MAX_ITEMS: usize = 20;
/// Devices kept for one member.
pub const MAX_DEVICES: usize = 4;
/// A service takes 4096 bytes: less RFC 8188's header (86), padding byte and tag, and our own tag,
/// nonce and AES-GCM tag.
const MAX_JSON: usize = 4096 - 86 - 1 - 16 - ID - 12 - 16;
/// Characters of a message that does not fit whole.
const CUT: usize = 200;
/// The first bytes of a notification: which member's secret opens it (`Address::id`).
const ID: usize = 8;

/// What a phone may ask to be told of.
pub const ROOM: &str = "room";
pub const PRIVATE: &str = "private";
pub const STREAM: &str = "stream";
pub const VOICE: &str = "voice";

pub(crate) fn hmac(key: &[u8; 32], data: &[u8]) -> [u8; 32] {
    let (mut inner, mut outer) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..32 {
        inner[i] ^= key[i];
        outer[i] ^= key[i];
    }
    let first = Sha256::new().chain_update(inner).chain_update(data).finalize();
    Sha256::new().chain_update(outer).chain_update(first).finalize().into()
}

/// Where one member may send this phone's notifications.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub endpoint: String,
    /// The browser's keys for the subscription (RFC 8291), base64url as it gives them.
    pub p256dh: String,
    pub auth: String,
    /// The key pair the phone made for this subscription (RFC 8292; P-256, the private key's 32
    /// bytes and the public one's 65, base64url): the service takes a notification only from who
    /// has it.
    pub vapid: String,
    /// Between the phone and this one member (32 bytes, base64url).
    pub secret: String,
    /// Which of `ROOM`, `PRIVATE`, `STREAM` and `VOICE`.
    pub on: Vec<String>,
}

pub(crate) fn bytes<const N: usize>(b64: &str) -> Option<[u8; N]> {
    B64.decode(b64).ok()?.try_into().ok()
}

/// Bytes as the addresses here have them (base64url).
pub fn text(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

impl Address {
    /// Whether it is one, at a service there is.
    pub fn holds(&self) -> bool {
        protocol::push::origin(&self.endpoint).is_some()
            && bytes::<65>(&self.p256dh).is_some_and(|k| k[0] == 4)
            && bytes::<16>(&self.auth).is_some()
            && bytes::<97>(&self.vapid).is_some()
            && bytes::<32>(&self.secret).is_some()
            && self.on.len() <= 8
            && self.on.iter().all(|e| e.len() <= 16)
    }

    fn wants(&self, event: &str) -> bool {
        self.on.iter().any(|e| e == event)
    }
}

/// This phone's own subscription, as the page keeps it.
#[derive(Deserialize, Clone, Debug)]
pub struct Mine {
    /// This phone among the ones with the same key.
    pub device: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
    pub vapid: String,
    /// Every member's secret comes from this one (32 bytes, base64url).
    pub master: String,
    pub on: Vec<String>,
}

impl Mine {
    /// The address for the member with `key`.
    pub fn for_member(&self, key: &str) -> Option<Address> {
        let secret = B64.encode(hmac(&bytes(&self.master)?, key.as_bytes()));
        Some(Address { endpoint: self.endpoint.clone(), p256dh: self.p256dh.clone(), auth: self.auth.clone(), vapid: self.vapid.clone(), secret, on: self.on.clone() })
    }
}

/// An address kept in the store: which member's, on which of their devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub key: String,
    pub device: String,
    pub to: Address,
}

/// One notification to send: `body` as the service encrypts it for the phone once more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    pub key: String,
    pub device: String,
    pub to: Address,
    pub body: Vec<u8>,
    pub ttl: u32,
}

#[cfg(not(target_arch = "wasm32"))]
impl Job {
    /// Its request: a POST to `to.endpoint` with this Authorization header and body
    /// (Content-Encoding: aes128gcm).
    pub fn request(&self) -> Result<(String, Vec<u8>), String> {
        #[cfg(pq)]
        return crate::webpush::request(&self.to, &self.body);
        #[cfg(not(pq))]
        Err("no libcrypto here".into())
    }
}

/// What became of a `Job`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// There is no such subscription any more.
    Gone,
    /// Not now: again after this many seconds, when it said how many.
    Later(Option<u32>),
    /// Never: it is let go.
    Refused,
}

impl Outcome {
    /// By the service's HTTP status (0: not reached) and its Retry-After.
    pub fn of(status: u16, retry_after: Option<u32>) -> Self {
        match status {
            200..=299 => Self::Sent,
            404 | 410 => Self::Gone,
            0 | 408 | 429 | 500..=599 => Self::Later(retry_after),
            _ => Self::Refused,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    Message(Box<Message>),
    Event { event: &'static str, name: String, ts: i64 },
}

/// The messages of `what`.
fn ids(what: &[What]) -> impl Iterator<Item = String> + '_ {
    what.iter().filter_map(|w| if let What::Message(m) = w { Some(m.id.clone()) } else { None })
}

/// A message in a notification: whole (`m`, kept by the phone when it opens) or, when it does not
/// fit, only what is shown of it.
fn item(w: &What, whole: bool) -> serde_json::Value {
    match w {
        What::Message(m) if whole => serde_json::json!({ "m": m }),
        What::Message(m) => serde_json::json!({ "id": m.id, "conv": m.conv, "name": m.name, "ts": m.ts, "text": m.text.chars().take(CUT).collect::<String>(), "files": m.files.len() }),
        What::Event { event, name, ts } => serde_json::json!({ "event": event, "name": name, "ts": ts }),
    }
}

/// The JSON of a notification from `room` with as many of `what` as fit, and how many those are.
fn pack(room: &str, what: &[What]) -> (String, usize) {
    let text = |items: &[serde_json::Value]| serde_json::json!({ "room": room, "items": items }).to_string();
    let (mut items, mut out) = (vec![], String::new());
    for w in what.iter().take(MAX_ITEMS) {
        let fits = [true, false].into_iter().find_map(|whole| {
            items.push(item(w, whole));
            let t = text(&items);
            if t.len() > MAX_JSON {
                items.pop();
            }
            (t.len() <= MAX_JSON).then_some(t)
        });
        match fits {
            Some(t) => out = t,
            None => break,
        }
    }
    (out, items.len())
}

/// `json` for the phone that gave `secret`: which secret (`ID` bytes), a nonce, AES-256-GCM.
#[cfg(pq)]
fn wrap(secret: &str, json: &str) -> Option<Vec<u8>> {
    let secret: [u8; 32] = bytes(secret)?;
    let mut nonce = [0u8; crate::pq::NONCE];
    getrandom::getrandom(&mut nonce).ok()?;
    let sealed = crate::pq::seal(&secret, &nonce, json.as_bytes()).ok()?;
    Some([&hmac(&secret, b"id")[..ID], &nonce, &sealed].concat())
}

/// Never without the encryption (macOS has none here): no notifications from there.
#[cfg(not(pq))]
fn wrap(_: &str, _: &str) -> Option<Vec<u8>> {
    None
}

/// One phone's notifications.
struct Slot {
    to: Address,
    /// The endpoint the last one went to.
    sent_to: String,
    waiting: Vec<What>,
    /// With the service now, since.
    sending: Vec<What>,
    since: i64,
    /// Nothing goes before this.
    next: i64,
    tries: u32,
}

/// What waits to go, by member and device. Nothing here knows the time: it is told.
#[derive(Default)]
struct Queue(HashMap<(String, String), Slot>);

impl Queue {
    fn add(&mut self, k: &Kept, w: What) {
        let s = self.0.entry((k.key.clone(), k.device.clone())).or_insert_with(|| Slot { to: k.to.clone(), sent_to: String::new(), waiting: vec![], sending: vec![], since: 0, next: i64::MIN, tries: 0 });
        s.to = k.to.clone();
        // The first ones: a flood's tail is caught up on when the phone opens.
        if s.waiting.len() < MAX_WAITING {
            s.waiting.push(w);
        }
    }

    /// The notifications that go now.
    fn due(&mut self, room: &str, now: i64) -> Vec<Job> {
        let mut out = vec![];
        for ((key, device), s) in &mut self.0 {
            if !s.sending.is_empty() && now - s.since >= LOST_MS {
                s.later(now, None);
            }
            // An event is news for a short time only (a phone's service did not answer).
            s.waiting.retain(|w| !matches!(w, What::Event { ts, .. } if now - ts > EVENT_TTL_S as i64 * 1000));
            if s.waiting.is_empty() || !s.sending.is_empty() || now < s.next {
                continue;
            }
            let (json, n) = pack(room, &s.waiting);
            let Some(body) = wrap(&s.to.secret, &json).filter(|_| n > 0) else {
                s.waiting.clear();
                continue;
            };
            s.sending = s.waiting.drain(..n).collect();
            s.since = now;
            s.sent_to = s.to.endpoint.clone();
            s.next = now + GATHER_MS;
            let ttl = if s.sending.iter().any(|w| matches!(w, What::Message(_))) { MESSAGE_TTL_S } else { EVENT_TTL_S };
            out.push(Job { key: key.clone(), device: device.clone(), to: s.to.clone(), body, ttl });
        }
        out
    }

    /// The phone has another address by now than the one the last notification went to: the next
    /// go there.
    fn moved(&mut self, k: &Kept) -> bool {
        let Some(s) = self.0.get_mut(&(k.key.clone(), k.device.clone())).filter(|s| s.sent_to != k.to.endpoint) else { return false };
        s.to = k.to.clone();
        true
    }

    /// The messages with the service now.
    fn sending(&self, key: &str, device: &str) -> Vec<String> {
        let s = self.0.get(&(key.to_string(), device.to_string()));
        s.into_iter().flat_map(|s| ids(&s.sending)).collect()
    }

    fn done(&mut self, key: &str, device: &str, o: Outcome, now: i64) {
        let k = (key.to_string(), device.to_string());
        if o == Outcome::Gone {
            self.0.remove(&k);
            return;
        }
        let Some(s) = self.0.get_mut(&k) else { return };
        match o {
            Outcome::Later(after) => s.later(now, after),
            _ => {
                s.sending.clear();
                s.tries = 0;
            }
        }
    }
}

impl Slot {
    fn later(&mut self, now: i64, after: Option<u32>) {
        self.tries += 1;
        let back = std::mem::take(&mut self.sending);
        if self.tries > TRIES {
            self.tries = 0;
            return;
        }
        self.waiting.splice(..0, back);
        let wait = (RETRY_MS << (self.tries - 1).min(8)).min(RETRY_MAX_MS);
        self.next = now + after.map_or(wait, |s| (s as i64 * 1000).clamp(GATHER_MS, 6 * RETRY_MAX_MS));
    }
}

type Send = Box<dyn Fn(Job) + std::marker::Send + Sync>;

/// The engine's part of it.
pub(crate) struct Push {
    state: Mutex<State>,
    send: OnceLock<Send>,
}

struct State {
    mine: Option<Mine>,
    /// Whether the person has this device in front of them.
    here: bool,
    queue: Queue,
    /// Messages sent to someone who is here: (message, their key, when to look for the ack).
    checks: Vec<(Message, String, i64)>,
    /// When each event was last told.
    told: HashMap<&'static str, i64>,
}

impl Default for Push {
    fn default() -> Self {
        Self { state: Mutex::new(State { mine: None, here: true, queue: Queue::default(), checks: vec![], told: HashMap::new() }), send: OnceLock::new() }
    }
}

impl Push {
    pub(crate) fn here(&self) -> bool {
        self.state.lock().unwrap().here
    }

    /// This phone's device and its address for the member with `key`; None: this is no phone.
    pub(crate) fn address_for(&self, key: &str) -> Option<(String, Address)> {
        let s = self.state.lock().unwrap();
        let mine = s.mine.as_ref()?;
        Some((mine.device.clone(), mine.for_member(key)?))
    }
}

impl Engine {
    /// `f` sends each notification and says what came of it (`pushed`). Set once; without it no
    /// notification is made, and a message still needs someone online.
    pub fn set_pusher(&self, f: impl Fn(Job) + std::marker::Send + Sync + 'static) {
        let _ = self.push.send.set(Box::new(f));
    }

    /// This phone's subscription, told to every member from now on; None: taken back from those
    /// here now (from the others when the service says it is gone).
    pub fn set_push(&self, mine: Option<Mine>) {
        let old = std::mem::replace(&mut self.push.state.lock().unwrap().mine, mine.clone());
        let Some(device) = mine.or(old).map(|m| m.device) else { return };
        for (peer, key) in self.peers().into_iter().map(|(p, k, _)| (p, k)) {
            let to = self.push.address_for(&key).map(|(_, a)| a);
            self.send_push_address(peer, &device, to);
        }
    }

    /// Whether the person is at this device (on a PC: whatever window they use): then what comes
    /// here needs no notification on their phone.
    pub fn set_here(&self, here: bool) {
        if std::mem::replace(&mut self.push.state.lock().unwrap().here, here) != here {
            self.tell_here(here);
        }
    }

    /// Whom a notification about `event` in chat `conv` may go to.
    fn push_to(&self, conv: &str, event: &str) -> Vec<Kept> {
        if self.push.send.get().is_none() {
            return vec![];
        }
        let kept = if conv == self.room() {
            self.read(|s| s.push_addresses(conv, None))
        } else {
            let Some((a, b)) = dm_keys(conv) else { return vec![] };
            self.read(|s| s.push_addresses(self.room(), Some(if a == self.my_key() { b } else { a })))
        };
        kept.unwrap_or_default().into_iter().filter(|k| k.key != self.my_key() && k.to.wants(event)).collect()
    }

    fn event_of(&self, conv: &str) -> &'static str {
        if conv == self.room() { ROOM } else { PRIVATE }
    }

    /// Whether a message to `conv` reaches someone with nobody online.
    pub fn push_reaches(&self, conv: &str) -> bool {
        !self.push_to(conv, self.event_of(conv)).is_empty()
    }

    /// Our new message: told to the phones of who does not have it in front of them.
    pub(crate) fn push_message(&self, m: &Message) {
        let to = self.push_to(&m.conv, self.event_of(&m.conv));
        if to.is_empty() {
            return;
        }
        let (active, now) = (self.active_keys(), self.now_ms());
        {
            let mut s = self.push.state.lock().unwrap();
            for k in to {
                if !active.contains(&k.key) {
                    s.queue.add(&k, What::Message(Box::new(m.clone())));
                } else if !s.checks.iter().any(|(c, key, _)| c.id == m.id && *key == k.key) {
                    s.checks.push((m.clone(), k.key, now + ACK_MS));
                }
            }
        }
        self.push_out(now);
    }

    /// `STREAM`: our stream started; `VOICE`: we are the first in voice.
    pub fn push_event(&self, event: &'static str) {
        let to = self.push_to(self.room(), event);
        let (active, now, name) = (self.active_keys(), self.now_ms(), self.my_name());
        {
            let mut s = self.push.state.lock().unwrap();
            if s.told.get(event).is_some_and(|t| now - t < EVENT_MS) {
                return;
            }
            s.told.insert(event, now);
            for k in to.iter().filter(|k| !active.contains(&k.key)) {
                s.queue.add(k, What::Event { event, name: name.clone(), ts: now });
            }
        }
        self.push_out(now);
    }

    /// What came of a notification.
    pub fn pushed(&self, key: &str, device: &str, o: Outcome) {
        let kept = if o == Outcome::Gone { self.read(|s| s.push_addresses(self.room(), Some(key))).unwrap_or_default() } else { vec![] };
        let (gone, sent) = {
            let queue = &mut self.push.state.lock().unwrap().queue;
            let gone = queue.0.get(&(key.to_string(), device.to_string())).filter(|_| o == Outcome::Gone).map(|s| s.sent_to.clone());
            // Only the old address is gone.
            let o = if kept.iter().any(|k| k.device == device && queue.moved(k)) { Outcome::Later(Some(0)) } else { o };
            let sent = if o == Outcome::Sent { queue.sending(key, device) } else { vec![] };
            queue.done(key, device, o, self.now_ms());
            (gone, sent)
        };
        for id in sent {
            self.told(&id);
        }
        if let Some(gone) = gone {
            if let Err(e) = self.write(|s| s.drop_endpoint(key, &gone)) {
                eprintln!("chat: cannot drop a phone's address: {e}");
            }
        }
    }

    /// Now and then: messages that did not arrive after all, what was gathered, what failed.
    pub(crate) fn push_tick(&self) {
        let now = self.now_ms();
        let late: Vec<_> = {
            let mut s = self.push.state.lock().unwrap();
            let (late, wait) = std::mem::take(&mut s.checks).into_iter().partition(|(_, _, at)| now >= *at);
            s.checks = wait;
            late
        };
        for (m, key, _) in late {
            if self.read(|s| s.acked_by(&m.id, &key)).unwrap_or(false) {
                continue;
            }
            let to = self.push_to(&m.conv, self.event_of(&m.conv));
            let mut s = self.push.state.lock().unwrap();
            for k in to.iter().filter(|k| k.key == key) {
                s.queue.add(k, What::Message(Box::new(m.clone())));
            }
        }
        self.push_out(now);
    }

    fn push_out(&self, now: i64) {
        let Some(send) = self.push.send.get() else { return };
        let waiting: Vec<String> = self.push.state.lock().unwrap().queue.0.values().flat_map(|s| ids(&s.waiting)).collect();
        // What was taken back meanwhile goes to nobody.
        if !waiting.is_empty() {
            let gone = self.read(|s| s.cancelled(&waiting)).unwrap_or_default();
            if !gone.is_empty() {
                for s in self.push.state.lock().unwrap().queue.0.values_mut() {
                    s.waiting.retain(|w| !matches!(w, What::Message(m) if gone.contains(&m.id)));
                }
            }
        }
        let due = self.push.state.lock().unwrap().queue.due(self.room(), now);
        due.into_iter().for_each(send);
    }

    /// A message that came in a notification from the member with key `from`: kept, as one that
    /// came over a link. False: not of this room's chats, or it does not hold.
    pub fn take_pushed(&self, from: &str, m: Message) -> bool {
        let now = self.now_ms();
        let ours = m.conv == self.room() || m.conv == dm_conv(self.my_key(), from);
        if !ours || m.author != from || m.ts < now - KEEP_DAYS * DAY_MS || m.ts > now + crate::engine::AHEAD_MS || m.verify().is_err() {
            return false;
        }
        match self.write(|s| s.add_new(&m, true)) {
            Ok(new) => {
                if new {
                    (self.events)(crate::Event::Message { msg: m, live: false });
                }
                true
            }
            Err(e) => {
                eprintln!("chat: cannot keep a message: {e}");
                false
            }
        }
    }
}

#[cfg(all(test, pq))]
mod tests {
    use super::*;
    use crate::engine::tests::Net;
    use crate::model::{room_conv, Identity};
    use crate::{SendError, SqliteStore};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    const DEVICE: &str = "phone";

    fn mine(on: &[&str]) -> Mine {
        let point = [&[4u8][..], &[1; 64]].concat();
        Mine {
            device: DEVICE.into(),
            endpoint: "https://web.push.apple.com/a".into(),
            p256dh: B64.encode(point),
            auth: B64.encode([2; 16]),
            vapid: B64.encode([3; 97]),
            master: B64.encode([5; 32]),
            on: on.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// What the phone reads of a notification from the member with `from`.
    fn read(j: &Job, from: &str) -> serde_json::Value {
        let secret: [u8; 32] = bytes(&mine(&[]).for_member(from).unwrap().secret).unwrap();
        assert_eq!(j.body[..ID], hmac(&secret, b"id")[..ID], "it finds whose it is");
        let plain = crate::pq::open(&secret, j.body[ID..ID + 12].try_into().unwrap(), &j.body[ID + 12..]).unwrap();
        serde_json::from_slice(&plain).unwrap()
    }

    fn texts(v: &serde_json::Value) -> Vec<&str> {
        v["items"].as_array().unwrap().iter().map(|i| i["m"]["text"].as_str().or(i["text"].as_str()).or(i["event"].as_str()).unwrap()).collect()
    }

    /// Ann (1) at a PC, and Bob's phone (2), whose address Ann has. What Ann's app sends is in
    /// the list.
    fn ann_and_bobs_phone(on: &[&str]) -> (Net, Arc<Mutex<Vec<Job>>>, Identity) {
        let (mut net, jobs, bob) = (Net::new(), Arc::new(Mutex::new(vec![])), Identity::generate());
        net.clock.store(crate::now_ms(), Ordering::SeqCst);
        net.add(1, "Ann", "r", SqliteStore::memory().unwrap(), Identity::generate());
        net.add(2, "Bob", "r", SqliteStore::memory().unwrap(), bob.clone());
        let out = jobs.clone();
        net.engines[&1].set_pusher(move |j| out.lock().unwrap().push(j));
        net.engines[&2].set_push(Some(mine(on)));
        net.link(1, 2);
        (net, jobs, bob)
    }

    fn later(net: &Net, ms: i64) {
        net.clock.fetch_add(ms, Ordering::SeqCst);
        net.engines[&1].tick();
        net.pump();
    }

    #[test]
    fn a_message_to_a_closed_phone_goes_as_a_notification_and_is_kept_there() {
        let (mut net, jobs, _) = ann_and_bobs_phone(&[ROOM]);
        net.unlink(1, 2);
        // Someone else being here changes nothing for Bob.
        net.add(5, "Eve", "r", SqliteStore::memory().unwrap(), Identity::generate());
        net.link(1, 5);
        let (ann, bob) = (net.engines[&1].clone(), net.engines[&2].clone());
        ann.send(&room_conv("r"), "are you there?", None).unwrap();
        let sent = jobs.lock().unwrap().clone();
        assert_eq!(sent.len(), 1);
        let v = read(&sent[0], ann.my_key());
        assert_eq!((v["room"].as_str(), texts(&v)), (Some("room:r"), vec!["are you there?"]));
        let m: Message = serde_json::from_value(v["items"][0]["m"].clone()).unwrap();
        assert!(!bob.take_pushed(&"a".repeat(64), m.clone()), "said to be from someone else");
        assert!(!bob.take_pushed(ann.my_key(), Message { text: "no".into(), ..m.clone() }), "changed");
        assert!(bob.take_pushed(ann.my_key(), m.clone()) && bob.take_pushed(ann.my_key(), m));
        assert_eq!(net.texts(2, &room_conv("r")), ["are you there?"]);
        // Bob asked for the room's only: a private one still needs him here.
        assert_eq!(ann.send(&dm_conv(ann.my_key(), bob.my_key()), "psst", None), Err(SendError::NobodyOnline));
    }

    #[test]
    fn the_phone_is_quiet_while_its_person_is_at_the_pc() {
        let (mut net, jobs, bob) = ann_and_bobs_phone(&[ROOM]);
        net.unlink(1, 2);
        net.add(3, "Bob", "r", SqliteStore::memory().unwrap(), bob);
        net.link(1, 3);
        let ann = net.engines[&1].clone();
        ann.send(&room_conv("r"), "one", None).unwrap();
        net.pump();
        later(&net, ACK_MS);
        assert!(jobs.lock().unwrap().is_empty(), "it came to the PC, in front of him");
        // The PC's link is dead and nobody knows yet: no ack comes.
        ann.send(&room_conv("r"), "two", None).unwrap();
        later(&net, ACK_MS - 1);
        assert!(jobs.lock().unwrap().is_empty());
        net.clock.fetch_add(1, Ordering::SeqCst);
        ann.tick();
        net.pump();
        later(&net, GATHER_MS);
        jobs.lock().unwrap().clear();
        net.engines[&3].set_here(false);
        net.pump();
        net.engines[&1].pushed(net.engines[&3].my_key(), DEVICE, Outcome::Sent);
        later(&net, GATHER_MS);
        ann.send(&room_conv("r"), "three", None).unwrap();
        assert_eq!(jobs.lock().unwrap().len(), 1, "he left the PC");
    }

    #[test]
    fn an_unacked_message_is_pushed_after_all() {
        let (net, jobs, _) = ann_and_bobs_phone(&[ROOM]);
        // Sent over the link, which never delivers it (nothing is pumped).
        net.engines[&1].send(&room_conv("r"), "lost", None).unwrap();
        net.clock.fetch_add(ACK_MS - 1, Ordering::SeqCst);
        net.engines[&1].tick();
        assert!(jobs.lock().unwrap().is_empty());
        net.clock.fetch_add(1, Ordering::SeqCst);
        net.engines[&1].tick();
        assert_eq!(jobs.lock().unwrap().len(), 1);
    }

    #[test]
    fn several_in_a_row_go_as_one_and_a_refused_one_goes_again() {
        let (mut net, jobs, _) = ann_and_bobs_phone(&[ROOM]);
        net.unlink(1, 2);
        let (ann, bob) = (net.engines[&1].clone(), net.engines[&2].my_key().to_string());
        let all = |n: usize| {
            let j = jobs.lock().unwrap();
            assert_eq!(j.len(), n);
            texts(&read(&j[n - 1], ann.my_key())).into_iter().map(String::from).collect::<Vec<_>>()
        };
        for t in ["1", "2", "3"] {
            ann.send(&room_conv("r"), t, None).unwrap();
        }
        assert_eq!(all(1), ["1"], "the first at once");
        ann.pushed(&bob, DEVICE, Outcome::Sent);
        later(&net, GATHER_MS - 1);
        assert_eq!(all(1), ["1"]);
        later(&net, 1);
        assert_eq!(all(2), ["2", "3"]);
        // Too many for the service (429): the same ones when it said.
        ann.pushed(&bob, DEVICE, Outcome::of(429, Some(60)));
        ann.send(&room_conv("r"), "4", None).unwrap();
        later(&net, 59_999);
        assert_eq!(jobs.lock().unwrap().len(), 2);
        later(&net, 1);
        assert_eq!(all(3), ["2", "3", "4"]);
        // The old address is gone, but the phone gave a new one meanwhile: that stays, and they go there.
        let mut moved = ann.read(|s| s.push_addresses("room:r", None)).unwrap().remove(0);
        let old = moved.to.endpoint.clone();
        moved.to.endpoint.push_str("/new");
        // (In another room it is told later.)
        ann.write(|s| s.keep_push("room:r", &moved)).unwrap();
        let rooms = || ["room:r", "room:new", "room:old"].map(|r| ann.read(|s| s.push_addresses(r, None)).unwrap().len());
        ann.write(|s| s.keep_push("room:new", &moved)).unwrap();
        ann.write(|s| s.keep_push("room:old", &Kept { to: Address { endpoint: old.clone(), ..moved.to.clone() }, ..moved.clone() })).unwrap();
        ann.pushed(&bob, DEVICE, Outcome::of(410, None));
        later(&net, GATHER_MS);
        assert_eq!(all(4), ["2", "3", "4"]);
        assert_eq!(rooms(), [1, 1, 0]);
        {
            let j = jobs.lock().unwrap();
            assert_eq!([&j[2].to.endpoint, &j[3].to.endpoint], [&old, &moved.to.endpoint]);
        }
        // The subscription is gone: so is the address, and nobody is reached.
        ann.pushed(&bob, DEVICE, Outcome::of(410, None));
        assert_eq!(ann.send(&room_conv("r"), "5", None), Err(SendError::NobodyOnline));
        assert_eq!(rooms(), [0; 3]);
    }

    #[test]
    fn what_was_taken_back_goes_to_no_phone_and_what_went_is_not_taken_back() {
        let (mut net, jobs, _) = ann_and_bobs_phone(&[ROOM]);
        net.unlink(1, 2);
        let (ann, bob) = (net.engines[&1].clone(), net.engines[&2].my_key().to_string());
        let clock = net.clock.clone();
        let send = |t: &str| {
            // Each its own time: they are listed by it.
            clock.fetch_add(1, Ordering::SeqCst);
            ann.send(&room_conv("r"), t, None).unwrap().id
        };
        let (one, two, _) = (send("one"), send("two"), send("three"));
        assert!(ann.can_cancel(&one), "with the service, nobody knows yet");
        ann.pushed(&bob, DEVICE, Outcome::Sent);
        assert_eq!((ann.can_cancel(&one), ann.cancel(&one)), (false, Err(crate::CancelError::Reached)));
        ann.cancel(&two).unwrap();
        later(&net, GATHER_MS);
        assert_eq!(texts(&read(&jobs.lock().unwrap()[1], ann.my_key())), ["three"]);
        // Taken back while it is with the service: not taken there, it does not go again; taken, it is here again.
        let four = send("four");
        ann.pushed(&bob, DEVICE, Outcome::Sent);
        later(&net, GATHER_MS);
        ann.cancel(&four).unwrap();
        ann.pushed(&bob, DEVICE, Outcome::Later(None));
        later(&net, RETRY_MAX_MS);
        assert_eq!(jobs.lock().unwrap().len(), 3);
        let five = send("five");
        assert_eq!(jobs.lock().unwrap().len(), 4);
        ann.cancel(&five).unwrap();
        ann.pushed(&bob, DEVICE, Outcome::Sent);
        assert_eq!(net.texts(1, &room_conv("r")), ["one", "three", "five"]);
        assert!(!ann.can_cancel(&five));
    }

    #[test]
    fn what_does_not_fit_is_cut() {
        let me = Identity::generate();
        let big = |c: &str| What::Message(Box::new(me.write("room:r", "Ann", 1, &c.repeat(6000), None, vec![])));
        let small = What::Message(Box::new(me.write("room:r", "Ann", 1, "hi", None, vec![])));
        let (json, n) = pack("room:r", &[small.clone(), big("ї"), small]);
        assert_eq!(n, 3);
        assert!(json.len() <= MAX_JSON);
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(texts(&v), ["hi", &"ї".repeat(CUT), "hi"]);
        // Every one of the longest kind goes in the end, and the whole is within the 4096 bytes.
        let (json, n) = pack("room:r", &vec![big("\u{1}"); 9]);
        assert!(n > 0 && n < 9 && json.len() <= MAX_JSON);
        let body = wrap(&B64.encode([1; 32]), &json).unwrap();
        assert!(86 + body.len() + 17 <= 4096);
    }

    #[test]
    fn a_stream_is_told_once_and_not_late() {
        let (mut net, jobs, _) = ann_and_bobs_phone(&[STREAM]);
        net.unlink(1, 2);
        let (ann, bob) = (net.engines[&1].clone(), net.engines[&2].my_key().to_string());
        ann.push_event(VOICE);
        assert!(jobs.lock().unwrap().is_empty(), "not asked for");
        ann.push_event(STREAM);
        ann.push_event(STREAM);
        let sent = jobs.lock().unwrap().clone();
        assert_eq!((sent.len(), sent[0].ttl), (1, EVENT_TTL_S));
        assert_eq!(texts(&read(&sent[0], ann.my_key())), ["stream"]);
        ann.pushed(&bob, DEVICE, Outcome::Later(None));
        later(&net, EVENT_TTL_S as i64 * 1000 + 1);
        assert_eq!(jobs.lock().unwrap().len(), 1, "old news");
    }

    #[test]
    fn who_only_has_a_known_name_gives_no_address_and_a_phone_takes_its_own_back() {
        let (mut net, _, _) = ann_and_bobs_phone(&[ROOM]);
        let ann = net.engines[&1].clone();
        let kept = || ann.read(|s| s.push_addresses("room:r", None)).unwrap().into_iter().map(|k| k.key).collect::<Vec<_>>();
        let bob = net.engines[&2].my_key().to_string();
        net.add(4, "Bob", "r", SqliteStore::memory().unwrap(), Identity::generate());
        net.engines[&4].set_push(Some(mine(&[ROOM])));
        net.link(1, 4);
        // A phone of today's page never sends it unasked; one made to does.
        net.engines[&4].send_push_address(1, DEVICE, mine(&[ROOM]).for_member(ann.my_key()));
        net.pump();
        assert_eq!(kept(), [bob]);
        net.engines[&2].set_push(None);
        net.pump();
        assert!(kept().is_empty());
        let mut elsewhere = mine(&[ROOM]);
        elsewhere.endpoint = "https://192.0.2.1/x".into();
        net.engines[&2].set_push(Some(elsewhere));
        net.pump();
        assert!(kept().is_empty(), "no push service");
    }
}
