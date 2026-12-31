//! `chat::Engine` for a page (web/src/chat.js): frames in and out as text, what the page shows
//! as JSON. The page keeps the store's bytes (`save`); here it lives in memory, one file for
//! every room, as on a PC.
#![cfg(target_arch = "wasm32")]

use chat::files::DataLink;
use chat::files_page::{Asked, FileCall, PageFile};
use chat::push::Outcome;
use chat::{Engine, Event, FileKey, Identity, SendError, SqliteStore};
use js_sys::Function;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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

/// The security code of two people by their keys, 60 digits; none: not two keys.
#[wasm_bindgen(js_name = securityCode)]
pub fn security_code(a: &str, b: &str) -> Option<String> {
    chat::secret::security_code(a, b)
}

/// The answer to a server's task (`protocol::make`) among `tries` from `from` on; none: not among
/// those. Throws when it asks for too much.
#[wasm_bindgen(js_name = solveTask)]
pub fn solve_task(task: &str, bits: u32, from: f64, tries: u32) -> Result<Option<f64>, JsValue> {
    if bits > protocol::make::MAX_BITS {
        return Err(error("the server asks for too much"));
    }
    let from = from as u64;
    Ok(protocol::make::solve_among(task, bits, from..from + tries as u64).map(|n| n as f64))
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

/// Whether two names read the same (look-alike letters are one).
#[wasm_bindgen(js_name = sameName)]
pub fn same_name(a: &str, b: &str) -> bool {
    chat::files::name_key(a) == chat::files::name_key(b)
}

/// What a QR code in a grey picture says (`luma`: a byte a pixel, rows of `width`).
#[wasm_bindgen(js_name = readQr)]
pub fn read_qr(luma: &[u8], width: usize) -> Option<String> {
    let height = luma.len().checked_div(width)?;
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * width + x]);
    image.detect_grids().into_iter().find_map(|g| g.decode().ok()).map(|(_, text)| text)
}

/// A SHA-256 taken piece by piece (a browser's own takes only the whole of it, in memory).
#[wasm_bindgen]
#[derive(Default)]
pub struct Sha(Sha256);

#[wasm_bindgen]
impl Sha {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Sha {
        Sha::default()
    }

    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The hash of all of it (hex). A new one starts.
    pub fn hex(&mut self) -> String {
        chat::hex(&self.0.finalize_reset())
    }
}

/// A piece of a file that came. `xfer` is text here and below: a page's numbers are too short.
#[wasm_bindgen(getter_with_clone)]
pub struct Piece {
    pub xfer: String,
    pub offset: f64,
    pub body: Vec<u8>,
}

#[derive(Deserialize)]
struct Shared {
    name: String,
    size: u64,
    sha256: String,
}

/// What may go to and from a member over the relay (`links.js`, `limits`).
#[derive(Deserialize)]
struct Limits {
    chat: bool,
    max_file: u64,
}

/// `f(peer)`: a member's `Limits` (JSON); none: anything.
struct PageLimits(Here<Function>);

impl PageLimits {
    fn of(&self, peer: u64) -> Option<Limits> {
        let said = self.0 .0.call1(&JsValue::NULL, &(peer as f64).into()).ok()?.as_string()?;
        serde_json::from_str(&said).ok()
    }
}

impl DataLink for PageLimits {
    // The page sends the pieces itself.
    fn send_data(&self, _: u64, _: Vec<u8>) -> bool {
        false
    }
    fn buffered(&self, _: u64) -> Option<u64> {
        None
    }
    fn max_file(&self, peer: u64) -> Option<u64> {
        self.of(peer).map(|l| l.max_file)
    }
    fn chat(&self, peer: u64) -> bool {
        self.of(peer).is_none_or(|l| l.chat)
    }
}

fn number(xfer: &str) -> u64 {
    xfer.parse().unwrap_or(0)
}

/// Why nothing was sent: 'nobody', 'big', 'empty', 'not-allowed' or the store's words.
fn not_sent(e: SendError) -> JsValue {
    error(match e {
        SendError::NobodyOnline => "nobody".to_string(),
        SendError::TooBig => "big".to_string(),
        SendError::Empty => "empty".to_string(),
        SendError::NotAllowed => "not-allowed".to_string(),
        SendError::Store(e) => e,
    })
}

/// One room's chat.
#[wasm_bindgen]
pub struct Chat {
    engine: Engine,
    /// What the engine said during a call: told to the page after it, when the page may call
    /// the engine again.
    events: Arc<Here<RefCell<Vec<Value>>>>,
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
                said.0.borrow_mut().extend(shown(e));
            },
        );
        // The page looks at the name the room shows, too.
        engine.admit_by_app();
        let said = events.clone();
        engine.set_file_page(move |c| {
            let said = &said;
            said.0.borrow_mut().push(asked(c));
        });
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

    /// Sends a message; its id. `later`: also with nobody here, they fetch it once they are.
    /// Throws as `not_sent`.
    pub fn send(&self, conv: &str, text: &str, reply_to: Option<String>, later: bool) -> Result<String, JsValue> {
        let sent = self.engine.share_page_files(conv, text, reply_to, vec![], later);
        self.tell();
        sent.map(|m| m.id).map_err(not_sent)
    }

    // ---- Files: the page has the bytes (web/src/files.js, `chat::files_page`)

    /// Sends a message with files, [{name, size, sha256}] (JSON); it (JSON), with their ids. Throws as `send`.
    #[wasm_bindgen(js_name = shareFiles)]
    pub fn share_files(&self, conv: &str, text: &str, reply_to: Option<String>, files: &str, later: bool) -> Result<String, JsValue> {
        let files: Vec<Shared> = serde_json::from_str(files).map_err(error)?;
        let files = files.into_iter().map(|f| PageFile { name: f.name, size: f.size, sha256: f.sha256 }).collect();
        let sent = self.engine.share_page_files(conv, text, reply_to, files, later);
        self.tell();
        sent.map(|m| json!(m).to_string()).map_err(not_sent)
    }

    /// Asks another device of ours or its `owner` (a key) for a file from byte `offset`, at most `rate` bytes
    /// a second (0: any), but for those in `without`: {peer, xfer, owner} (JSON; `owner`: it is
    /// theirs), or {direct} when it is too
    /// big for the relay (`setLimits`); none: no such device is here.
    #[wasm_bindgen(js_name = askFile)]
    pub fn ask_file(&self, file: &str, owner: &str, offset: f64, rate: f64, without: Vec<f64>) -> Result<Option<String>, JsValue> {
        let without: Vec<u64> = without.into_iter().map(|p| p as u64).collect();
        let asked = self.engine.ask_page_file(&FileKey { id: file.into(), owner: owner.into() }, offset as u64, rate as u64, &without).map_err(error)?;
        Ok(match asked {
            Asked::Of(peer, xfer, owner) => Some(json!({ "peer": peer, "xfer": xfer.to_string(), "owner": owner }).to_string()),
            Asked::NeedsDirect => Some(json!({ "direct": true }).to_string()),
            Asked::Nobody => None,
        })
    }

    /// `f(peer)`: what may go to and from a member now, {chat, max_file} (JSON); none: anything.
    #[wasm_bindgen(js_name = setLimits)]
    pub fn set_limits(&self, f: Function) {
        self.engine.set_page_limits(PageLimits(Here(f)));
    }

    /// Our limit for a transfer to us changed.
    #[wasm_bindgen(js_name = fileRate)]
    pub fn file_rate(&self, peer: f64, xfer: &str, rate: f64) {
        self.engine.page_file_rate(peer as u64, number(xfer), rate as u64);
    }

    /// We want no more of a transfer.
    #[wasm_bindgen(js_name = stopFile)]
    pub fn stop_file(&self, peer: f64, xfer: &str) {
        self.engine.stop_page_file(peer as u64, number(xfer));
    }

    /// We do not send what they asked for.
    #[wasm_bindgen(js_name = refuseFile)]
    pub fn refuse_file(&self, peer: f64, xfer: &str, why: &str) {
        self.engine.refuse_page_file(peer as u64, number(xfer), why);
    }

    /// A piece of a file as it goes on `peer`'s files channel; empty: it must not go.
    #[wasm_bindgen(js_name = piece)]
    pub fn piece(&self, peer: f64, xfer: &str, offset: f64, body: &[u8]) -> Vec<u8> {
        self.engine.page_piece(peer as u64, number(xfer), offset as u64, body)
    }

    /// What came on `peer`'s files channel; none: not a piece of theirs.
    #[wasm_bindgen(js_name = openPiece)]
    pub fn open_piece(&self, peer: f64, data: &[u8]) -> Option<Piece> {
        self.engine.open_page_piece(peer as u64, data).map(|p| Piece { xfer: p.xfer.to_string(), offset: p.offset as f64, body: p.body })
    }

    /// A chat's last `limit` messages before `before` (ms; none: up to now), oldest first (JSON).
    pub fn history(&self, conv: &str, before: Option<f64>, limit: usize) -> String {
        json!(self.engine.history(conv, before.map(|t| t as i64), limit)).to_string()
    }

    /// As `history`, with those passed on by someone else whose author nothing speaks for here:
    /// each has `folded` (JSON).
    #[wasm_bindgen(js_name = historyAll)]
    pub fn history_all(&self, conv: &str, before: Option<f64>, limit: usize) -> String {
        let all = self.engine.history_all(conv, before.map(|t| t as i64), limit);
        let each = all.into_iter().map(|(m, folded)| {
            let mut v = json!(m);
            if folded {
                v["folded"] = true.into();
            }
            v
        });
        Value::Array(each.collect()).to_string()
    }

    /// These folded messages were looked at: not new once their author is known.
    #[wasm_bindgen(js_name = lookedAt)]
    pub fn looked_at(&self, ids: Vec<String>) {
        self.engine.looked_at(&ids);
    }

    /// The user trusts whoever wrote message `id` of this room: their key.
    #[wasm_bindgen(js_name = trustAuthor)]
    pub fn trust_author(&self, id: &str) -> Option<String> {
        let who = self.engine.trust_author(id);
        self.tell();
        who.map(|(_, key)| key)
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

    /// Whether another device of ours has our message `id`.
    #[wasm_bindgen(js_name = onOurDevice)]
    pub fn on_our_device(&self, id: &str) -> bool {
        self.engine.on_our_device(id)
    }

    /// Whether our message `id` can be taken back: nobody else has it.
    #[wasm_bindgen(js_name = canCancel)]
    pub fn can_cancel(&self, id: &str) -> bool {
        self.engine.can_cancel(id)
    }

    /// Takes back our message `id` (`cancelled` follows); false: it is too late.
    pub fn cancel(&self, id: &str) -> bool {
        let done = self.engine.cancel(id).is_ok();
        self.tell();
        done
    }

    /// Message `id` was taken back: for our other devices in this room.
    #[wasm_bindgen(js_name = tellCancelled)]
    pub fn tell_cancelled(&self, id: &str) {
        self.engine.tell_cancelled(id);
    }

    /// How many messages of each chat are not read, in every room: {chat: count} (JSON).
    pub fn unread(&self) -> String {
        json!(self.engine.unread().into_iter().collect::<std::collections::BTreeMap<_, _>>()).to_string()
    }

    /// Chat `conv` is read; the messages that were not until now, for `tellRead`.
    #[wasm_bindgen(js_name = readChat)]
    pub fn read_chat(&self, conv: &str) -> Vec<String> {
        self.engine.read_chat(conv)
    }

    /// These were read here: for our other devices in this room.
    #[wasm_bindgen(js_name = tellRead)]
    pub fn tell_read(&self, ids: Vec<String>) {
        self.engine.tell_read(&ids);
    }

    /// The last `n` of the others' messages in `conv` are not read (a page before this counted them).
    #[wasm_bindgen(js_name = unreadLast)]
    pub fn unread_last(&self, conv: &str, n: usize) {
        self.engine.unread_last(conv, n);
    }

    /// Everyone who wrote what is kept here, as they are shown: {key: name} (JSON).
    pub fn authors(&self) -> String {
        json!(self.engine.authors().into_iter().collect::<std::collections::BTreeMap<_, _>>()).to_string()
    }

    /// Something of ours came to chat `conv` from another device of ours: the others fetch it.
    #[wasm_bindgen(js_name = passOn)]
    pub fn pass_on(&self, conv: &str) {
        self.engine.pass_on(conv);
    }

    /// Lets the member on link `peer` in, who proved `key` as `name`: chat and files go both ways.
    pub fn admit(&self, peer: f64, key: &str, name: &str) {
        self.engine.admit(peer as u64, key, name);
        self.tell();
    }

    /// The name of the person with `key`, who calls themselves `name`: with the start of the key
    /// when it is another's or ours.
    #[wasm_bindgen(js_name = personName)]
    pub fn person_name(&self, name: &str, key: &str) -> String {
        self.engine.person_name(name, key)
    }

    /// Our signature that we are the member `id` of this room, for the member `to`.
    #[wasm_bindgen(js_name = signMember)]
    pub fn sign_member(&self, id: f64, to: f64) -> String {
        self.engine.sign_member(id as u64, to as u64)
    }

    /// Whose such a signature is (`chat::Engine::signed_member`), from the member `id` shown as
    /// `name`, for us as `to`; none: nobody's we know. For what is shown only.
    #[wasm_bindgen(js_name = signedMember)]
    pub fn signed_member(&self, id: f64, to: f64, name: &str, sig: &str) -> Option<String> {
        self.engine.signed_member(id as u64, to as u64, name, sig)
    }

    /// The user trusts `key` for `name` in this room.
    pub fn trust(&self, name: &str, key: &str) {
        self.engine.trust(name, key);
        self.tell();
    }

    /// The room's secret for an invite link (`chat::Engine::invite_secret`).
    #[wasm_bindgen(js_name = inviteSecret)]
    pub fn invite_secret(&self) -> Option<String> {
        let secret = self.engine.invite_secret();
        self.tell();
        secret
    }

    /// The secret of the invite this room was joined by; before any link opens.
    #[wasm_bindgen(js_name = cameWithSecret)]
    pub fn came_with_secret(&self, secret: &str) {
        self.engine.came_with_secret(secret);
        self.tell();
    }

    /// The keys of the people whose security code (`securityCode`) the user compared.
    pub fn verified(&self) -> Vec<String> {
        self.engine.verified()
    }

    #[wasm_bindgen(js_name = setVerified)]
    pub fn set_verified(&self, key: &str, on: bool) {
        self.engine.set_verified(key, on);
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
        self.engine.set_busy(since.map(|t| t as i64), true);
    }

    /// The members the page does not show, of `all`: nothing the engine says tells of them.
    #[wasm_bindgen(js_name = setHidden)]
    pub fn set_hidden(&self, members: Vec<f64>, all: Vec<f64>) {
        self.engine.set_hidden(members.into_iter().map(|id| id as u64).collect(), &all.into_iter().map(|id| id as u64).collect());
        self.tell();
    }

    /// Where the person is hidden, for their other devices: [{room, on, at}] as JSON.
    #[wasm_bindgen(js_name = setHiddenRooms)]
    pub fn set_hidden_rooms(&self, rooms: &str) -> Result<(), JsValue> {
        self.engine.set_hidden_rooms(&serde_json::from_str::<Vec<chat::HiddenRoom>>(rooms).map_err(error)?);
        self.tell();
        Ok(())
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
            for e in said {
                let _ = self.on_event.call1(&JsValue::NULL, &e.to_string().into());
            }
        }
    }
}

/// An event for the page; None for what it does not show (direct connections, pictures of streams).
fn shown(e: Event) -> Option<Value> {
    Some(match e {
        Event::Message { msg, live } => json!({ "type": "message", "message": msg, "live": live }),
        Event::Delivered { id, count } => json!({ "type": "delivered", "id": id, "count": count }),
        Event::Cancelled { id } => json!({ "type": "cancelled", "id": id }),
        Event::Read => json!({ "type": "read" }),
        Event::Folded { conv } => json!({ "type": "folded", "conv": conv }),
        Event::Peer { peer, key, name, trusted, uninvited } => json!({ "type": "peer", "peer": peer, "key": key, "name": name, "trusted": trusted, "uninvited": uninvited }),
        Event::PeerGone { peer } => json!({ "type": "gone", "peer": peer }),
        Event::KeyChanged { key, name } => json!({ "type": "key-changed", "key": key, "name": name }),
        Event::InBetween { peer, key, name } => json!({ "type": "in-between", "peer": peer, "key": key, "name": name }),
        Event::Busy { peer, since, now } => json!({ "type": "busy", "peer": peer, "since": since, "now": now }),
        Event::Hidden { rooms } => json!({ "type": "hidden", "rooms": rooms }),
        // (Held until now as `uninvited`: the same as one trusted from the start.)
        Event::Invited { peer, key, name } => json!({ "type": "peer", "peer": peer, "key": key, "name": name, "trusted": true, "uninvited": false }),
        Event::TooOld { peer } => json!({ "type": "too-old", "peer": peer }),
        Event::File { .. } | Event::Upload { .. } | Event::Direct { .. } | Event::StillAsked { .. } | Event::Still { .. } => return None,
    })
}

/// What a member's link says of files.
fn asked(c: FileCall) -> Value {
    match c {
        FileCall::Get { peer, file, xfer, offset, rate } => json!({ "type": "file-asked", "peer": peer, "file": file.id, "owner": file.owner, "xfer": xfer.to_string(), "offset": offset, "rate": rate }),
        FileCall::Rate { peer, xfer, rate } => json!({ "type": "file-rate", "peer": peer, "xfer": xfer.to_string(), "rate": rate }),
        FileCall::Stop { peer, xfer } => json!({ "type": "file-stop", "peer": peer, "xfer": xfer.to_string() }),
        FileCall::Refused { peer, xfer, why } => json!({ "type": "file-refused", "peer": peer, "xfer": xfer.to_string(), "why": why }),
    }
}
