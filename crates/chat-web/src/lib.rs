//! `chat::Engine` for a page (web/src/chat.js): frames in and out as text, what the page shows
//! as JSON. The page keeps the store's bytes (`save`); here it lives in memory, one file for
//! every room, as on a PC.
#![cfg(target_arch = "wasm32")]

use chat::push::Outcome;
use chat::{Engine, Event, Identity, SendError, SqliteStore};
use js_sys::Function;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::path::Path;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

const DB: &str = "chat.db";

/// A page has one thread; the engine asks for what may cross threads.
struct Here<T>(T);
unsafe impl<T> Send for Here<T> {}
unsafe impl<T> Sync for Here<T> {}

fn error(e: impl ToString) -> JsValue {
    js_sys::Error::new(&e.to_string()).into()
}

fn identity(key: &str, pq: &str) -> Result<Identity, JsValue> {
    Identity::from_secret_hex(key).and_then(|i| i.with_pq_hex(pq)).ok_or_else(|| error("the key in the profile is damaged"))
}

/// New keys, as the app keeps them in its files: the Ed25519 one's 32 bytes and the ML-DSA one.
#[wasm_bindgen(js_name = newPqKey)]
pub fn new_pq_key() -> Result<Vec<u8>, JsValue> {
    chat::pq::SignKey::generate().and_then(|k| k.to_bytes()).map_err(error)
}

/// The public key of a profile's keys (hex); throws when either is no key.
#[wasm_bindgen(js_name = publicKey)]
pub fn public_key(key: &str, pq: &str) -> Result<String, JsValue> {
    Ok(identity(key, pq)?.public())
}

/// Takes a store's bytes (a profile's history, or what `save` gave) in place of the one here.
/// Before any `Chat` is made.
#[wasm_bindgen]
pub fn load(db: &[u8]) -> Result<(), JsValue> {
    chat::store::load_db(db, Path::new(DB)).map_err(error)
}

/// The store's bytes, for the page to keep.
#[wasm_bindgen]
pub fn save() -> Result<Vec<u8>, JsValue> {
    chat::store::save_db(Path::new(DB)).map_err(error)
}

/// What a QR code in a grey picture says (`luma`: a byte a pixel, rows of `width`).
#[wasm_bindgen(js_name = readQr)]
pub fn read_qr(luma: &[u8], width: usize) -> Option<String> {
    let height = luma.len().checked_div(width)?;
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * width + x]);
    image.detect_grids().into_iter().find_map(|g| g.decode().ok()).map(|(_, text)| text)
}

/// One room's chat.
#[wasm_bindgen]
pub struct Chat {
    engine: Engine,
    /// What the engine said during a call: told to the page after it, when the page may call
    /// the engine again.
    events: Arc<Here<RefCell<Vec<Event>>>>,
    on_event: Function,
}

#[wasm_bindgen]
impl Chat {
    /// `send(peer, text)`: a frame to a member's link. `on_event(json)`: what to show.
    /// `binding(peer)`: what a proof on that link is tied to (`links.js`).
    #[wasm_bindgen(constructor)]
    pub fn new(key: &str, pq: &str, name: &str, room: &str, send: Function, on_event: Function, binding: Function) -> Result<Chat, JsValue> {
        let store = SqliteStore::open(Path::new(DB)).map_err(error)?;
        let events = Arc::new(Here(RefCell::new(vec![])));
        let (send, binding, said) = (Here(send), Here(binding), events.clone());
        let engine = Engine::new(
            identity(key, pq)?,
            name,
            chat::room_conv(room),
            Box::new(store),
            move |peer, text| {
                let send = &send;
                let _ = send.0.call2(&JsValue::NULL, &(peer as f64).into(), &text.into());
            },
            move |e| {
                let said = &said;
                said.0.borrow_mut().push(e);
            },
        );
        engine.set_binding(move |peer| {
            let binding = &binding;
            binding.0.call1(&JsValue::NULL, &(peer as f64).into()).ok()?.as_string()
        });
        Ok(Chat { engine, events, on_event })
    }

    /// The chat link with `peer` opened.
    pub fn open(&self, peer: f64) {
        self.engine.link_open(peer as u64);
        self.tell();
    }

    /// The chat link with `peer` closed.
    pub fn closed(&self, peer: f64) {
        self.engine.link_closed(peer as u64);
        self.tell();
    }

    /// Text came on the chat link with `peer`.
    pub fn frame(&self, peer: f64, text: &str) {
        self.engine.on_frame(peer as u64, text);
        self.tell();
    }

    /// Every few seconds.
    pub fn tick(&self) {
        self.engine.tick();
        self.tell();
    }

    /// The room's own chat, as the other calls take it.
    pub fn room(&self) -> String {
        self.engine.room().into()
    }

    /// The private chat with the member who has `key`.
    pub fn private(&self, key: &str) -> String {
        chat::dm_conv(self.engine.my_key(), key)
    }

    /// Sends a message; its id. Throws 'nobody', 'big', 'empty', 'not-allowed' or the store's words.
    pub fn send(&self, conv: &str, text: &str, reply_to: Option<String>) -> Result<String, JsValue> {
        let sent = self.engine.send(conv, text, reply_to);
        self.tell();
        sent.map(|m| m.id).map_err(|e| {
            error(match e {
                SendError::NobodyOnline => "nobody".to_string(),
                SendError::TooBig => "big".to_string(),
                SendError::Empty => "empty".to_string(),
                SendError::NotAllowed => "not-allowed".to_string(),
                SendError::Store(e) => e,
            })
        })
    }

    /// A chat's last `limit` messages before `before` (ms; none: up to now), oldest first (JSON).
    pub fn history(&self, conv: &str, before: Option<f64>, limit: usize) -> String {
        json!(self.engine.history(conv, before.map(|t| t as i64), limit)).to_string()
    }

    /// The chats with messages, newest first (JSON).
    pub fn chats(&self) -> String {
        json!(self.engine.history_convs()).to_string()
    }

    /// Kept messages with all the words of `text`, newest first (JSON).
    pub fn search(&self, text: &str, limit: usize) -> String {
        json!(self.engine.search(&chat::Search { text: text.into(), ..Default::default() }, limit)).to_string()
    }

    /// How many others have our message `id`.
    pub fn delivered(&self, id: &str) -> usize {
        self.engine.delivered(id)
    }

    /// The user trusts `key` for `name` in this room.
    pub fn trust(&self, name: &str, key: &str) {
        self.engine.trust(name, key);
    }

    /// `f(json)` sends each notification, {key, device, to, body (base64url), ttl}, and says what
    /// came of it (`pushed`), later: not during the call.
    #[wasm_bindgen(js_name = setPusher)]
    pub fn set_pusher(&self, f: Function) {
        let f = Here(f);
        self.engine.set_pusher(move |j| {
            let f = &f;
            let job = json!({ "key": j.key, "device": j.device, "to": j.to, "body": chat::push::text(&j.body), "ttl": j.ttl });
            let _ = f.0.call1(&JsValue::NULL, &job.to_string().into());
        });
    }

    /// This person is the first in voice in this room: told to the phones of who is not here.
    #[wasm_bindgen(js_name = firstInVoice)]
    pub fn first_in_voice(&self) {
        self.engine.push_event(chat::push::VOICE);
    }

    /// The push service's answer to a notification: its HTTP status (0: not reached) and Retry-After.
    pub fn pushed(&self, key: &str, device: &str, status: u16, retry_after: Option<u32>) {
        self.engine.pushed(key, device, Outcome::of(status, retry_after));
    }

    /// This phone's subscription (`chat::push::Mine`, JSON) for the members to send to; none: no more.
    #[wasm_bindgen(js_name = setPush)]
    pub fn set_push(&self, mine: Option<String>) -> Result<(), JsValue> {
        self.engine.set_push(mine.map(|m| serde_json::from_str(&m)).transpose().map_err(error)?);
        self.tell();
        Ok(())
    }

    /// Whether the person has this page in front of them.
    #[wasm_bindgen(js_name = setHere)]
    pub fn set_here(&self, here: bool) {
        self.engine.set_here(here);
    }

    /// Keeps a message (JSON) that came in a notification from the member with key `from`; false
    /// when it is not one of this room's.
    #[wasm_bindgen(js_name = takePushed)]
    pub fn take_pushed(&self, from: &str, message: &str) -> bool {
        let kept = serde_json::from_str(message).is_ok_and(|m| self.engine.take_pushed(from, m));
        self.tell();
        kept
    }

    /// Since when this device is in voice or watching (ms; none: it is not), for the person's
    /// other ones.
    #[wasm_bindgen(js_name = setBusy)]
    pub fn set_busy(&self, since: Option<f64>) {
        self.engine.set_busy(since.map(|t| t as i64));
    }

    /// Our other devices look whether they lack something of chat `conv`.
    #[wasm_bindgen(js_name = tellDevices)]
    pub fn tell_devices(&self, conv: &str) {
        self.engine.tell_devices(conv);
    }

    fn tell(&self) {
        loop {
            // Taken out first: the page may call the engine from its handler.
            let said = std::mem::take(&mut *self.events.0.borrow_mut());
            if said.is_empty() {
                return;
            }
            for e in said.into_iter().filter_map(shown) {
                let _ = self.on_event.call1(&JsValue::NULL, &e.to_string().into());
            }
        }
    }
}

/// An event for the page; None for what it does not show (files and direct connections).
fn shown(e: Event) -> Option<Value> {
    Some(match e {
        Event::Message { msg, live } => json!({ "type": "message", "message": msg, "live": live }),
        Event::Delivered { id, count } => json!({ "type": "delivered", "id": id, "count": count }),
        Event::Peer { peer, key, name, trusted } => json!({ "type": "peer", "peer": peer, "key": key, "name": name, "trusted": trusted }),
        Event::PeerGone { peer } => json!({ "type": "gone", "peer": peer }),
        Event::KeyChanged { key, name } => json!({ "type": "key-changed", "key": key, "name": name }),
        Event::InBetween { peer, key, name } => json!({ "type": "in-between", "peer": peer, "key": key, "name": name }),
        Event::Busy { peer, since, now } => json!({ "type": "busy", "peer": peer, "since": since, "now": now }),
        Event::TooOld { peer } => json!({ "type": "too-old", "peer": peer }),
        Event::File { .. } | Event::Upload { .. } | Event::Direct { .. } => return None,
    })
}
