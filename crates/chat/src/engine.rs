//! The chat between this member and the others online in one room, over text frames on the
//! chat links. Per link: both sides say who they are ("hello": their key, name and a fresh
//! nonce) and prove it (a signature over the other's nonce); only then does anything else
//! count. Then each tells what it has ("have": per day of the last 30, a count and a hash of
//! the ids, for the room's chat and the two's private chat); for a day that differs the
//! other asks its ids ("want" / "ids") and fetches what it lacks ("get" / "msg"). A new
//! message goes to everyone online it is for ("msg" live), and each acks it ("ack").
//!
//! Between two devices of one person also: which messages are read ("unread" asks, "read" says)
//! and which of theirs were taken back before anyone had them ("cancel"; "kept": someone has it).
//!
//! A message is accepted only when its author's signature holds, it belongs to a chat this
//! link may carry (the room's; a private chat only between its two), and its time is within
//! the kept 30 days. A synced message only when it was asked for; one by someone nothing speaks
//! for here is kept folded (`Engine::unknown_author`).

use crate::model::{dm_conv, dm_keys, random_hex, verify_sig, FileKey, Identity, Message, MAX_TEXT};
use crate::store::{Cancel, ChatStore, DaySum, Source};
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
pub(crate) const AHEAD_MS: i64 = 10 * 60_000;
/// Ids per "ids" frame, and per "get".
const IDS_PER_FRAME: usize = 1000;
const GET_PER_FRAME: usize = 200;
/// The most message ids asked of one member and not come yet (`Frame::Ids`): ~2 MB. A room's
/// whole kept history is asked at once when a member comes (5000 cut a big one into rounds
/// 5 minutes apart, review 2026-12-02). Let go of at each resync (ids never answered).
const MAX_ASKED: usize = 50_000;

/// Whether a name ends as one marked by `Engine::name_shown` (" · 1a2b3c4d", with any such
/// sign): someone may write another's key start into their own name.
fn looks_marked(name: &str) -> bool {
    let end: Vec<char> = name.chars().rev().take(11).collect();
    end.len() == 11 && end[..8].iter().all(char::is_ascii_hexdigit) && end[8] == ' ' && !end[9].is_alphanumeric() && end[10] == ' '
}

/// How a direct connection's own room chat begins (`room_conv` of "direct-<random>"): one that
/// is no room anyone shares, its names known for that connection only.
pub const DIRECT_ROOM: &str = "room:direct-";
/// Everyone's "have" is asked again this often (a message sent while a link was not up).
const RESYNC_MS: i64 = 5 * 60_000;
/// What was asked of a member is still on its way until none of it came for this long; only then
/// is it let go of, and asked for again.
const ASK_AGAIN_MS: i64 = 60_000;
/// More changes than this of the secrets a member shows on one link are not looked at: no app
/// comes near it, with `MAX_SECRETS` a room.
const MAX_SHOWN: usize = 4 * crate::secret::MAX_SECRETS;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "k", rename_all = "lowercase")]
enum Frame {
    /// `pq`: the post-quantum layer's part (`seal::PqHello`; none from macOS).
    /// `v`: the link proof the sender signs: 2 (`link_v2`, over both keys and the sender's `pq`
    /// part). A lower one is from before 0.5 and is not taken.
    Hello { key: String, name: String, nonce: String, #[serde(default)] v: u8, #[serde(default, skip_serializing_if = "Option::is_none")] pq: Option<serde_json::Value> },
    /// `pq`: the layer's part (`seal::PqProof`), when both hellos had one. `v`: 2, `sig` is
    /// `link_v2`. `room`: shows that the sender knows the room's secrets (`secret::tag` over what
    /// `sig` signs, one for each; none before 0.6.0-beta.5, which ignores it).
    Proof { sig: String, #[serde(default)] v: u8, #[serde(default, skip_serializing_if = "Option::is_none")] pq: Option<serde_json::Value>, #[serde(default, skip_serializing_if = "Vec::is_empty")] room: Vec<String> },
    /// Sealed only: the sender has the link's keys (0.5, both with the layer). The link counts
    /// as proven only once it came: a handshake that held on one side only leaves no half-sealed
    /// link (round 1 of the 0.5 review).
    Ready {},
    /// A part `i` of `of` of a sealed frame (`seal::Seal::seal_text`; 0.5 on both sides only).
    Sealed { i: usize, of: usize, b: String },
    /// `folded`: it is so at the sender's, another device of ours; not said to others.
    Msg { m: Message, #[serde(default)] live: bool, #[serde(default, skip_serializing_if = "std::ops::Not::not")] folded: bool },
    Ack { id: String },
    /// `reply`: send yours back if they differ (a resync asks for both ways).
    Have { conv: String, days: Vec<DaySum>, #[serde(default)] reply: bool },
    Want { conv: String, day: i64 },
    Ids { conv: String, day: i64, ids: Vec<String> },
    Get { ids: Vec<String> },
    /// A file from byte `offset`, its pieces marked `xfer`.
    /// `rate`: the most bytes a second the asker takes now (0: no limit). `owner`: whose file it
    /// is, asked of another device of ours, which may have others' files too; none: the one asked
    /// owns it, or the asker is older than 0.6.0-beta.7 (which ignores it).
    Fget { file: String, xfer: u64, offset: u64, #[serde(default)] rate: u64, #[serde(default, skip_serializing_if = "Option::is_none")] owner: Option<String> },
    /// The asker's limit for transfer `xfer` changed.
    Frate { xfer: u64, rate: u64 },
    Fstop { xfer: u64 },
    Ferr { xfer: u64, why: String },
    /// A direct connection asked for in a private chat (0.5; older versions ignore it):
    /// `what` is "invite", "answer", "decline" or "cancel"; `id` the invite's; `text` the
    /// connection's invite or answer text. Not kept: it is for now only.
    Direct { what: String, id: String, #[serde(default)] text: String },
    /// Where to send notifications for the sender's phone `device` (`push`); none: nowhere any
    /// more. Older versions ignore it and the next one.
    Push { device: String, #[serde(default, skip_serializing_if = "Option::is_none")] to: Option<crate::push::Address> },
    /// Whether the sender's person has this device in front of them. Said by 0.6 and later;
    /// one that never says is taken as in front.
    Here { active: bool },
    /// The room's secrets the sender knows (`secret`), for a member let in (`Engine::tells`): who
    /// came without them has them from now on.
    Secrets { secrets: Vec<String> },
    /// `Proof::room` again, for the same link: the sender's secrets changed since.
    Invited { room: Vec<String> },
    /// Between two devices of one person: since when the sender's is the one in voice or watching
    /// (none: it is not), and whether that is just now (`Engine::set_busy`).
    Busy { since: Option<i64>, now: bool },
    /// The next four are between two devices of one person too; others' are not taken, and one
    /// older than 0.6.0-beta.3 ignores them. These messages are read.
    Read { ids: Vec<String> },
    /// These are not read at the sender's: which of them are, at the other? (`Read`)
    Unread { ids: Vec<String> },
    /// These of ours are taken back (`Engine::cancel`).
    Cancel { ids: Vec<String> },
    /// Rooms where the person chose to be hidden or not, for all their devices
    /// (`Engine::set_hidden_rooms`). One older than 0.6.0-beta.6 ignores it.
    Hidden { rooms: Vec<HiddenRoom> },
    /// This one is not: the members with the keys `by` have it, or a phone was `told` of it.
    Kept { id: String, by: Vec<String>, #[serde(default)] told: bool },
    /// Asks a streamer for one picture of what they stream (`Engine::ask_still`). One older than
    /// 0.6.0-beta.7 ignores it, and no answer means no picture.
    Still {},
    /// The picture asked for: a JPEG in base64, taken `ms` ago.
    Stilled { ms: u64, jpeg: String },
}

/// A choice of the person: whether they are hidden in room `room`, made at `at` (ms). Of two for
/// one room the later holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenRoom {
    pub room: String,
    pub on: bool,
    pub at: i64,
}

/// Of these in one frame and kept.
pub const MAX_HIDDEN_ROOMS: usize = 200;

/// The longest invite or answer text of a direct connection taken from a member.
const MAX_DIRECT_TEXT: usize = 16_000;
/// Frames kept of a member who waits to be let in (`Peer::early`).
const MAX_EARLY: usize = 8;
/// The longest picture of a stream (`Frame::Stilled`), base64, so that its frame fits `MAX_FRAME`.
pub const MAX_STILL: usize = 56_000;
/// A member's asks for a picture of our stream are answered no more often than this.
const STILL_EVERY_MS: i64 = 2_000;
const DIRECT_KINDS: [&str; 4] = ["invite", "answer", "decline", "cancel"];

/// `asked`: the key of the member it goes to.
pub(crate) fn frame_fget(file: &FileKey, asked: &str, xfer: u64, offset: u64, rate: u64) -> String {
    let owner = (file.owner != asked).then(|| file.owner.clone());
    frame(&Frame::Fget { file: file.id.clone(), xfer, offset, rate, owner })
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
    Fget(PeerId, String, String, Option<String>, u64, u64, u64),
    Frate(PeerId, u64, u64),
    Fstop(PeerId, u64),
    Ferr(PeerId, u64, String),
    PeerBack(String),
    /// They showed other secrets now (`Engine::look_again`).
    LookAgain(PeerId),
}

/// A store write `handle` leaves to do once the engine's lock is let go (`Engine::apply`): a
/// write may wait for the disk (a commit's fsync), and every reader of the engine's state (the
/// UI's peers, every link's next frame) waited for it.
enum Write {
    /// A message that passed every check (`live` as it came), and what is known of its author.
    Add(Message, bool, Author),
    /// An ack from the member whose key is the second.
    Ack(String, String),
    /// The member whose key is the third has all we have of a chat on a day.
    AckDay(String, i64, String),
    /// The ML-DSA key kept for the member with the Ed25519 key (`ChatStore::pin_pq`; empty:
    /// seen with a 0.5 link, no layer).
    Pin(String, Vec<u8>),
    /// The key for a name in this room (`ChatStore::set_named_key`).
    NameKey(String, String),
    /// The room's secrets as a member told them, and what speaks for that member (`Engine::word_of`).
    Secrets(Vec<String>, Word),
    /// A phone's address for notifications, or none any more: key, device.
    Push(String, String, Option<crate::push::Address>),
    /// Read on another device of ours.
    Read(Vec<String>),
    /// Taken back on our device `peer`.
    Cancel(PeerId, Vec<String>),
    /// One of ours taken back here is with the members with these keys, or a phone was told of it.
    Restore(String, Vec<String>, bool),
}

/// What is known of who wrote a message, besides what the store has.
#[derive(Clone, Copy, PartialEq)]
enum Author {
    /// The member it came from, one let in here or ourselves, or our other device has it as any other.
    Known,
    /// They wait to be let in here, or our other device has it folded.
    Doubted,
    /// Someone passed it on.
    Unmet,
}

/// Idle read-only ways in to the store kept for the next reads (`Engine::read`).
const IDLE_READERS: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A message new here (`live`: just sent; else caught up on). Also our own.
    Message { msg: Message, live: bool },
    /// Our message `id` is now with `count` others.
    Delivered { id: String, count: usize },
    /// Our message `id` was taken back, here or on another device of ours: the app tells our
    /// devices in every room (`Engine::tell_cancelled`).
    Cancelled { id: String },
    /// Messages were read on another device of ours.
    Read,
    /// A message was kept folded in `conv` (`Engine::history_all`). Once its author is known here,
    /// it comes as a `Message`.
    Folded { conv: String },
    /// A member proved who they are. `trusted`: their key is the one known for their name in
    /// this room (or the first seen); false: the name was seen with another key before, so
    /// their chat, files and media wait for the user's "Trust" (`Engine::trust`,
    /// `Engine::admit`). `uninvited`: not trusted because nothing says who they are: a new name and
    /// key, without the secret of this room that its invites carry.
    Peer { peer: PeerId, key: String, name: String, trusted: bool, uninvited: bool },
    /// One who was `uninvited` has shown the room's secret since, or we came to know it: trusted
    /// now, and let in as with `Peer`.
    Invited { peer: PeerId, key: String, name: String },
    PeerGone { peer: PeerId },
    /// A file's state here changed (a download's progress, done, failed).
    File { file: FileKey, state: FileState },
    /// How far our upload of a file to `peer` got.
    Upload { file: FileKey, peer: PeerId, sent: u64, size: u64 },
    /// The member with `key` comes with another ML-DSA key than before, bound by the same
    /// Ed25519 key (a new install, a lost key file): kept in place of the old one (the user's
    /// call 2026-12-10, "accept and show"); the UI says so.
    KeyChanged { key: String, name: String },
    /// A member's proof on link `peer` does not hold for this link (it names other DTLS
    /// certificates, or is not theirs): someone is in between (round 4 of the review).
    InBetween { peer: PeerId, key: String, name: String },
    /// A member's hello is one of a version before 0.5: not taken.
    TooOld { peer: PeerId },
    /// Another device of ours (`Engine::devices`) is in voice or watching since then (`now`: just
    /// started), or no more.
    Busy { peer: PeerId, since: Option<i64>, now: bool },
    /// Where the person is hidden, by another device of ours (`Engine::set_hidden_rooms`).
    Hidden { rooms: Vec<HiddenRoom> },
    /// A member (proven `key`) sent a direct connection's step (`Frame::Direct`).
    Direct { peer: PeerId, key: String, name: String, what: String, id: String, text: String },
    /// A member asks for a picture of our stream (`Engine::send_still` answers).
    StillAsked { peer: PeerId },
    /// A picture of a member's stream that we asked for (`Engine::ask_still`), taken `ms` ago: a
    /// JPEG in base64, not looked into yet.
    Still { peer: PeerId, ms: u64, jpeg: String },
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelError {
    /// Someone has it already, or their phone was told of it.
    Reached,
    /// Not a message of ours that is here.
    NotOurs,
    Store(String),
}

/// What speaks for a member besides an earlier meeting.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Word {
    Nothing,
    /// The user pressed "Trust" on this link.
    User,
    /// The user compared the security code with them.
    Compared,
    /// They know a secret we are sure of, or are another device of ours.
    Secret,
}

struct Peer {
    /// Ours, for them to sign.
    nonce: String,
    /// Theirs, as they said, and the one they gave us to sign.
    key: Option<String>,
    their_nonce: String,
    name: String,
    proven: bool,
    /// They showed that they know a secret of this room we are sure of (`ChatStore::sure_secrets`).
    sure: bool,
    /// What they showed (`Frame::Proof::room`, `Frame::Invited`), and over what (their link proof's
    /// text): looked at again when we come to know another secret.
    tags: Vec<String>,
    their_said: String,
    /// How often they showed other secrets on this link (`MAX_SHOWN`).
    showed: usize,
    /// Our own link proof's text, and the secrets we showed on this link.
    said: String,
    shown: Vec<String>,
    /// They wait only because nothing says who they are (`Event::Peer`).
    uninvited: bool,
    /// The user trusted them on this link (`Engine::trust`).
    by_user: bool,
    /// Proven, and chat and files may go both ways (`Engine::admit`). Until then nothing of the
    /// chats is sent to them or taken from them.
    admitted: bool,
    /// Something of theirs came before they were let in and was not taken: asked back then.
    missed: bool,
    /// What they said of themselves meanwhile (`Here`, `Push`, `Busy`): taken once let in.
    early: Vec<Frame>,
    /// They have that device in front of them (`Frame::Here`).
    active: bool,
    /// Their proof held and the link's keys are set; waiting for their `Frame::Ready` (since).
    pending: bool,
    pending_since: i64,
    /// `pq_digest` of our hello's and their hello's layer parts ("" for none).
    my_digest: String,
    their_digest: String,
    /// Ids we asked them for.
    asked: HashSet<String>,
    /// When any of `asked` was last asked for or came.
    asked_at: i64,
    /// Live messages from them this second: (second, count).
    rate: (i64, u32),
    /// When they last asked for a picture of our stream, and whether one of theirs is awaited.
    still_asked_at: i64,
    still_wanted: bool,
    /// The post-quantum handshake (`seal`): our one-time keys and hello part, theirs, and the
    /// encapsulation we made to them (its secret, and what we sent).
    #[cfg(pq)]
    pq: PeerPq,
}

impl Peer {
    /// What was asked and never came (pruned there) is let go of, so it is asked again if still
    /// missing. Not while it comes: it would be refused as unasked, and sent a second time.
    fn let_go(&mut self, now: i64) {
        if now - self.asked_at >= ASK_AGAIN_MS {
            self.asked.clear();
        }
    }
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
    /// Each store write takes that much longer (a slow disk).
    #[cfg(test)]
    write_slow: Option<std::time::Duration>,
    pub(crate) send: Send,
    pub(crate) events: Events,
    now: Now,
    pub(crate) files: crate::files::Files,
    pub(crate) push: crate::push::Push,
    /// Since when this device is in voice or watching (`set_busy`).
    busy: Mutex<Option<i64>>,
    /// Members who asked not to be shown (`set_hidden`).
    hidden: Mutex<std::collections::HashSet<PeerId>>,
    /// Chats with people who are here and may not know of us now (`set_waiting`).
    waiting: Mutex<std::collections::HashSet<String>>,
    /// Where we are hidden ourselves (`set_hidden_rooms`).
    hidden_rooms: Mutex<Vec<HiddenRoom>>,
    /// Tests only: STREAMER_DEBUG_CHAT_NO_SYNC: nothing is caught up on.
    no_sync: bool,
    /// Tests only: STREAMER_DEBUG_CHAT_LEAK_DM: private messages go to everyone and are taken
    /// from anyone (the spoiled variant for the gate).
    leak_dm: bool,
    /// The post-quantum layer of each link (`seal`).
    #[cfg(pq)]
    pub(crate) seal: std::sync::Arc<crate::seal::Seal>,
    /// The app lets each proven member in itself (`admit_by_app`).
    by_app: std::sync::atomic::AtomicBool,
    /// Held while a frame's sealed parts go out: two frames to one member never interleave.
    send_lock: Mutex<()>,
    /// What ties a link proof to the link it came on (`set_binding`; none: "").
    binding: std::sync::OnceLock<Box<dyn Fn(PeerId) -> Option<String> + std::marker::Send + Sync>>,
}

const LINK_CONTEXT_V2: &str = "backseat-chat-link-v2\n";

/// What a member signs to prove its key on a link: the other's nonce, both keys (so a
/// proof made for one member cannot be passed on to another: round 1 of the 0.5 review, a
/// member relaying a third one's proof) and its own hello's layer part (so it cannot be cut).
/// `bind`: the link's own (`Engine::set_binding`: both DTLS fingerprints), so that one passed on
/// whole, both ways, by someone in between does not hold either (round 2 of the review).
fn link_v2(nonce: &str, signer: &str, receiver: &str, signer_pq: &str, bind: &str) -> String {
    format!("{LINK_CONTEXT_V2}{nonce}\n{signer}\n{receiver}\n{signer_pq}\n{bind}")
}

/// Starts what a member signs to be known by before any link (`Engine::sign_member`).
const MEMBER_CONTEXT: &str = "backseat-room-member-v1\n";

/// The room and both ids are named: it holds for no other room, member or reader.
fn member(room: &str, id: PeerId, to: PeerId) -> String {
    format!("{MEMBER_CONTEXT}{room}\n{id}\n{to}")
}

/// A hello's layer part as it came (or as we send it), in one string to sign: "" for none.
fn pq_digest(v: Option<&serde_json::Value>) -> String {
    use sha2::{Digest, Sha256};
    let Some(v) = v else { return String::new() };
    // Its four fields as `seal::PqHello` has them, read here on every platform (macOS has no
    // layer and no `seal`, but signs and checks the digest of the other's part).
    #[derive(Deserialize)]
    struct Part {
        x: String,
        kem: String,
        id: String,
        bind: String,
    }
    let text = match serde_json::from_value::<Part>(v.clone()) {
        Ok(h) => format!("{}\n{}\n{}\n{}", h.x, h.kem, h.id, h.bind),
        Err(_) => v.to_string(),
    };
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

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
        let reader = store.reader();
        let e = Self {
            me,
            my_key,
            name: Mutex::new(name.into()),
            room,
            inner: Mutex::new(Inner { peers: HashMap::new(), last_prune: i64::MIN, last_resync: 0 }),
            store: Mutex::new(store),
            reader,
            readers: Mutex::default(),
            #[cfg(test)]
            write_slow: None,
            send: Box::new(send),
            events: Arc::new(events),
            files: Default::default(),
            push: Default::default(),
            busy: Mutex::default(),
            hidden: Mutex::default(),
            waiting: Mutex::default(),
            hidden_rooms: Mutex::default(),
            now: Box::new(now),
            no_sync: std::env::var_os("STREAMER_DEBUG_CHAT_NO_SYNC").is_some(),
            leak_dm: std::env::var_os("STREAMER_DEBUG_CHAT_LEAK_DM").is_some(),
            #[cfg(pq)]
            seal: Default::default(),
            by_app: Default::default(),
            send_lock: Mutex::new(()),
            binding: std::sync::OnceLock::new(),
        };
        e.prune();
        e.inner.lock().unwrap().last_resync = (e.now)();
        e
    }

    /// The user trusts `key` for `name` in this room (the "Trust" on a changed key).
    pub fn trust(&self, name: &str, key: &str) {
        if let Err(e) = self.write(|s| s.add_name_key(&self.room, &crate::files::name_key(name), key)) {
            eprintln!("chat: cannot keep a name's key: {e}");
        }
        for p in self.inner.lock().unwrap().peers.values_mut().filter(|p| p.key.as_deref() == Some(key)) {
            p.by_user = true;
        }
        self.unfold(key);
    }

    /// The user trusts whoever wrote the message `id` of this room, under the name on it.
    pub fn trust_author(&self, id: &str) -> Option<(String, String)> {
        let m = self.read(|s| s.get(&[id.to_string()])).ok()?.pop().filter(|m| m.conv == self.room)?;
        let name = crate::files::shown_name(&m.name);
        self.trust(&name, &m.author);
        Some((name, m.author))
    }

    /// What the member with `key` wrote here and others passed on is folded no more.
    fn unfold(&self, key: &str) {
        match self.write(|s| s.unfold(&self.room, key)) {
            Ok(msgs) => msgs.into_iter().for_each(|msg| (self.events)(Event::Message { msg, live: false })),
            Err(e) => eprintln!("chat: cannot show a member's messages: {e}"),
        }
    }

    /// Whether the message, passed on by someone else, is by one nothing speaks for here: such a
    /// member would wait to be let in (`proven_now`), and so does what they wrote. What is from before
    /// we came to the room is not: whoever let us in had it.
    fn unknown_author(&self, s: &dyn ChatStore, m: &Message, author: Author) -> Result<bool, String> {
        if author == Author::Known || !m.conv.starts_with("room:") || m.conv.starts_with(DIRECT_ROOM) {
            return Ok(false);
        }
        if s.knows_key(&m.conv, &m.author)? || s.verified()?.contains(&m.author) {
            return Ok(false);
        }
        if author == Author::Doubted {
            return Ok(true);
        }
        let name = crate::files::name_key(&crate::files::shown_name(&m.name));
        Ok(s.first_met(&m.conv)?.is_some_and(|t| m.ts >= t) && (name.is_empty() || !s.name_keys(&m.conv, &name)?.is_empty() || !s.secrets(&m.conv)?.is_empty()))
    }

    /// The room's secret for an invite link: the one there is, else a new one, which the members
    /// here are told. None on a direct connection, which is no room, and when it cannot be kept.
    pub fn invite_secret(&self) -> Option<String> {
        self.with_secrets(crate::secret::or_new).into_iter().next()
    }

    /// The secret of the invite we came by (`secret::first`).
    pub fn came_with_secret(&self, secret: &str) {
        self.with_secrets(|s, room| crate::secret::first(s, room, secret));
    }

    /// The room's secrets after `f`. When it changed them, everyone here is shown that we know them
    /// (first: who sees it takes them from us), and those let in are told them (`tells`).
    fn with_secrets(&self, f: impl FnOnce(&mut dyn ChatStore, &str) -> Result<Vec<String>, String>) -> Vec<String> {
        if self.room.starts_with(DIRECT_ROOM) {
            return vec![];
        }
        let all = |s: &dyn ChatStore| Ok::<_, String>((s.secrets(&self.room)?, s.sure_secrets(&self.room)?));
        let (before, (secrets, sure)) = match self.write(|s| {
            let before = all(&*s)?;
            f(s, &self.room)?;
            Ok::<_, String>((before, all(&*s)?))
        }) {
            Ok(k) => k,
            Err(e) => {
                eprintln!("chat: cannot keep the room's secret: {e}");
                return vec![];
            }
        };
        if before != (secrets.clone(), sure.clone()) {
            let mut out = vec![];
            for (id, p) in self.inner.lock().unwrap().peers.iter_mut().filter(|(_, p)| p.proven) {
                self.show(*id, p, &secrets, &mut out);
                if p.admitted && self.tells(p) {
                    out.push((*id, frame(&Frame::Secrets { secrets: sure.clone() })));
                }
            }
            self.flush(out, vec![]);
            self.look_again(None);
        }
        secrets
    }

    /// Shows `p` that we know `secrets`, unless they were shown already on this link.
    fn show(&self, peer: PeerId, p: &mut Peer, secrets: &[String], out: &mut Vec<(PeerId, String)>) {
        if p.shown != secrets {
            p.shown = secrets.to_vec();
            out.push((peer, frame(&Frame::Invited { room: secrets.iter().map(|s| crate::secret::tag(s, &self.room, &p.said)).collect() })));
        }
    }

    /// What speaks for the member `p`.
    fn word_of(&self, p: &Peer) -> Word {
        if p.sure || p.key.as_deref() == Some(&self.my_key) {
            Word::Secret
        } else if p.key.as_ref().is_some_and(|k| self.read(|s| s.verified()).unwrap_or_default().contains(k)) {
            Word::Compared
        } else if p.by_user {
            Word::User
        } else {
            Word::Nothing
        }
    }

    /// Whether `p`, let in, is told the secrets we are sure of: anyone, where one was here before
    /// them or was made here; else only one something speaks for, as we may have let in anyone
    /// before it came.
    fn tells(&self, p: &Peer) -> bool {
        self.read(|s| s.has_own_secret(&self.room)).unwrap_or(false) || self.word_of(p) != Word::Nothing
    }

    /// Whether `p`'s tags are of one of our secrets, and of one we are sure of.
    fn shows(&self, p: &Peer) -> (bool, bool) {
        let of = |ours: Result<Vec<String>, String>| !p.tags.is_empty() && crate::secret::tagged(&p.tags, &ours.unwrap_or_default(), &self.room, &p.their_said);
        self.read(|s| (of(s.secrets(&self.room)), of(s.sure_secrets(&self.room))))
    }

    /// The secrets here changed, or the ones `peer` shows: who waited only for that is let in.
    fn look_again(&self, only: Option<PeerId>) {
        let (mut out, mut wait) = (vec![], vec![]);
        for (id, p) in self.inner.lock().unwrap().peers.iter_mut().filter(|(id, p)| p.proven && only.is_none_or(|o| o == **id)) {
            let (known, sure) = self.shows(p);
            if sure && !p.sure {
                p.sure = true;
                if p.admitted {
                    out.push((*id, frame(&Frame::Secrets { secrets: self.read(|s| s.sure_secrets(&self.room)).unwrap_or_default() })));
                }
            }
            if known && p.uninvited {
                wait.push((*id, p.key.clone().unwrap_or_default(), p.name.clone()));
            }
        }
        self.flush(out, vec![]);
        for (peer, key, name) in wait {
            let known = crate::files::name_key(&name);
            // (The name is someone else's by now: they wait on.)
            if !self.read(|s| s.name_keys(&self.room, &known)).is_ok_and(|keys| keys.is_empty() || keys.contains(&key)) {
                continue;
            }
            // Once, whoever looks; not one on a link made anew meanwhile.
            let waits = self.inner.lock().unwrap().peers.get_mut(&peer).is_some_and(|p| p.key.as_ref() == Some(&key) && std::mem::take(&mut p.uninvited));
            if !waits {
                continue;
            }
            if let Err(e) = self.write(|s| s.add_name_key(&self.room, &known, &key)) {
                eprintln!("chat: cannot keep a name's key: {e}");
            }
            if !self.by_app.load(std::sync::atomic::Ordering::SeqCst) {
                self.admit(peer, &key, &name);
            }
            (self.events)(Event::Invited { peer, key, name });
        }
    }

    /// Whether the member on link `peer` still waits for a secret (`Event::Peer`'s `uninvited`).
    pub fn uninvited(&self, peer: PeerId) -> bool {
        self.inner.lock().unwrap().peers.get(&peer).is_some_and(|p| p.uninvited)
    }

    /// The keys of the people whose security code the user compared (`secret::security_code`).
    pub fn verified(&self) -> Vec<String> {
        self.read(|s| s.verified()).unwrap_or_default()
    }

    pub fn set_verified(&self, key: &str, on: bool) {
        if let Err(e) = self.write(|s| s.set_verified(key, on)) {
            eprintln!("chat: cannot keep a compared key: {e}");
        }
    }

    /// The keys of who is here with a device in front of them.
    pub(crate) fn active_keys(&self) -> HashSet<String> {
        self.inner.lock().unwrap().peers.values().filter(|p| p.admitted && p.active).filter_map(|p| p.key.clone()).collect()
    }

    pub(crate) fn send_push_address(&self, peer: PeerId, device: &str, to: Option<crate::push::Address>) {
        self.send_frame(peer, &frame(&Frame::Push { device: device.into(), to }));
    }

    pub(crate) fn tell_here(&self, active: bool) {
        for (peer, ..) in self.peers() {
            self.send_frame(peer, &frame(&Frame::Here { active }));
        }
    }

    pub(crate) fn now_ms(&self) -> i64 {
        (self.now)()
    }

    /// The name `m` is shown under. Its author wrote it there, and one with a changed app could
    /// write anyone's: one that is ours, or known with other keys only (an old key of the same
    /// person, before a reinstall, or someone else under their name), has the start of its
    /// author's key after it.
    pub fn name_shown(&self, m: &Message) -> String {
        // By the names known in the message's own room, whichever room's engine shows it (a
        // search finds them all). A private chat has none, nor has a direct connection.
        if m.conv.starts_with("room:") && !m.conv.starts_with(DIRECT_ROOM) {
            self.name_for(&m.name, &m.author, |s, name| s.name_keys(&m.conv, name))
        } else {
            self.person_name(&m.name, &m.author)
        }
    }

    /// `name_shown` outside any room (private chats): by the names known in all of them,
    /// whichever engine is asked. (Ours is this engine's: it may differ by room.)
    pub fn person_name(&self, name: &str, key: &str) -> String {
        self.name_for(name, key, |s, name| s.name_keys_anywhere(name))
    }

    fn name_for(&self, name: &str, key: &str, known: impl FnOnce(&dyn ChatStore, &str) -> Result<Vec<String>, String>) -> String {
        // Without invisible or direction characters.
        let shown = crate::files::shown_name(name);
        if key == self.my_key {
            return shown;
        }
        let said = crate::files::name_key(&shown);
        // Ours is marked on anyone else, also on one let in under it.
        let ours = said == crate::files::name_key(&self.my_name());
        // (A store error marks it.)
        if !said.is_empty() && !ours && !looks_marked(&shown) && self.read(|s| known(s, &said)).is_ok_and(|k| k.is_empty() || k.iter().any(|k| k == key)) {
            return shown;
        }
        let start: String = key.chars().take(8).collect();
        if shown.is_empty() {
            start
        } else {
            format!("{shown} · {start}")
        }
    }

    /// From now on no proven member is let in by the engine itself, not even a trusted one: the
    /// app checks more (the name the room shows) and calls `admit`. Set before links open.
    pub fn admit_by_app(&self) {
        self.by_app.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Lets the member on link `peer` in: from now on chat and files go both ways, and each
    /// catches up on what the other has. Only while the link is still the one of the member who
    /// proved `key` as `name` (`Event::Peer`): one made anew may be someone else's.
    pub fn admit(&self, peer: PeerId, key: &str, name: &str) {
        let (mut out, early);
        out = vec![];
        {
            let mut i = self.inner.lock().unwrap();
            let Some(p) = i.peers.get_mut(&peer).filter(|p| p.proven && !p.admitted && p.key.as_deref() == Some(key) && p.name == name) else { return };
            self.let_in(peer, p, key, (self.now)(), &mut out);
            early = std::mem::take(&mut p.early);
        }
        self.flush(out, vec![]);
        for f in early {
            self.on_opened(peer, f, true, String::new());
        }
        self.unfold(key);
        self.files_peer_back(key);
    }

    /// From now on chat and files go both ways with `p`: what they need to know of us first, then
    /// what we have.
    fn let_in(&self, peer: PeerId, p: &mut Peer, key: &str, now: i64, out: &mut Vec<(PeerId, String)>) {
        let own = key == self.my_key;
        (p.admitted, p.uninvited) = (true, false);
        if !self.push.here() {
            out.push((peer, frame(&Frame::Here { active: false })));
        }
        if let Some((device, to)) = self.push.address_for(key).filter(|_| !own) {
            out.push((peer, frame(&Frame::Push { device, to: Some(to) })));
        }
        if let Some(since) = self.busy.lock().unwrap().filter(|_| own) {
            out.push((peer, frame(&Frame::Busy { since: Some(since), now: false })));
        }
        let rooms = if own { self.hidden_rooms.lock().unwrap().clone() } else { vec![] };
        if !rooms.is_empty() {
            out.push((peer, frame(&Frame::Hidden { rooms })));
        }
        let secrets = self.read(|s| s.sure_secrets(&self.room)).unwrap_or_default();
        if !secrets.is_empty() && self.tells(p) {
            out.push((peer, frame(&Frame::Secrets { secrets })));
        }
        // Asked back only if their own "have" was not taken: asked for twice, each message
        // of a catch-up would come twice.
        let missed = std::mem::take(&mut p.missed);
        self.haves(peer, key, now, missed, out);
    }

    /// What ties a link proof to the link with a member (the links' `binding`: both DTLS
    /// fingerprints). Set once, before links open; the same on every member of a version.
    pub fn set_binding(&self, f: impl Fn(PeerId) -> Option<String> + std::marker::Send + Sync + 'static) {
        let _ = self.binding.set(Box::new(f));
    }

    /// The link's binding now ("" with none).
    fn binding_of(&self, peer: PeerId) -> String {
        self.binding.get().and_then(|f| f(peer)).unwrap_or_default()
    }

    /// Reads the store through a read-only way in (never waiting for a write), else through
    /// the store itself. Never call it from inside `write`.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&dyn ChatStore) -> R) -> R {
        crate::ui_thread::disk("reading the chat");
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

    /// Writes to the store (never under `inner`).
    pub(crate) fn write<R>(&self, f: impl FnOnce(&mut dyn ChatStore) -> R) -> R {
        crate::ui_thread::disk("writing the chat");
        let mut s = self.store.lock().unwrap();
        #[cfg(test)]
        if let Some(d) = self.write_slow {
            std::thread::sleep(d);
        }
        f(&mut **s)
    }

    /// Does `handle`'s store writes; what they bring for the UI goes into `events`.
    fn apply(&self, writes: Vec<Write>, events: &mut Vec<Event>) {
        for w in writes {
            match w {
                Write::Add(m, live, author) => match self.write(|s| {
                    // (A store error folds it.)
                    let folded = self.unknown_author(&*s, &m, author).unwrap_or(true);
                    Ok::<_, String>((if folded { s.add_folded(&m)? } else { s.add_new(&m, m.author != self.my_key)? }, folded))
                }) {
                    Ok((true, false)) => events.push(Event::Message { msg: m, live }),
                    Ok((true, true)) => events.push(Event::Folded { conv: m.conv }),
                    Ok((false, _)) => {}
                    Err(e) => eprintln!("chat: cannot keep a message: {e}"),
                },
                Write::Ack(id, key) => {
                    // Taken back while it was on its way there.
                    if key != self.my_key && self.taken_back(&id).is_some_and(|m| self.allowed(&m.conv, &key)) {
                        self.restore(&id, &[], false, events);
                    }
                    // (Our own other device counts for nobody anyway: `delivered`.)
                    let hidden = key != self.my_key && self.is_hidden(&key);
                    let count = self.write(|s| {
                        let mine = s.get(std::slice::from_ref(&id)).ok().and_then(|v| v.into_iter().next()).is_some_and(|m| m.author == self.my_key && self.allowed(&m.conv, &key));
                        if mine && hidden {
                            s.quiet(&id, &key).ok()?;
                        }
                        (mine && s.ack(&id, &key).is_ok()).then_some(())
                    });
                    if count.is_some() {
                        events.push(Event::Delivered { count: self.delivered(&id), id });
                    }
                }
                Write::AckDay(conv, day, key) => {
                    // (Our own other device counts for nobody anyway: `delivered`.)
                    let hidden = key != self.my_key && self.is_hidden(&key);
                    let kept = self.write(|s| {
                        if hidden {
                            s.quiet_day(&conv, day, &self.my_key, &key)?;
                        }
                        s.ack_day(&conv, day, &self.my_key, &key)
                    });
                    match kept {
                        Ok(Some(id)) => events.push(Event::Delivered { count: self.delivered(&id), id }),
                        Ok(None) => {}
                        Err(e) => eprintln!("chat: cannot keep what came to a member: {e}"),
                    }
                }
                Write::NameKey(name, key) => {
                    if let Err(e) = self.write(|s| s.add_name_key(&self.room, &name, &key)) {
                        eprintln!("chat: cannot keep a name's key: {e}");
                    }
                }
                Write::Secrets(secrets, word) => {
                    self.with_secrets(|s, room| {
                        // One the user let in may have been told anything by those they met
                        // before: enough where there is no other secret here than theirs; with a
                        // compared code, where the other is only heard of.
                        let sure = match word {
                            Word::Secret => true,
                            Word::Compared => s.sure_secrets(room)?.is_empty(),
                            Word::User => s.sure_secrets(room)?.is_empty() && s.secrets(room)?.iter().all(|h| secrets.contains(h)),
                            Word::Nothing => false,
                        };
                        s.keep_secrets(room, &secrets, if sure { Source::Sure } else { Source::Heard })
                    });
                }
                Write::Push(key, device, to) => {
                    let kept = self.write(|s| match to {
                        Some(to) => s.keep_push(&self.room, &crate::push::Kept { key, device, to }),
                        None => s.drop_push(&self.room, &key, &device),
                    });
                    if let Err(e) = kept {
                        eprintln!("chat: cannot keep a phone's address: {e}");
                    }
                }
                Write::Read(ids) => match self.write(|s| s.read(&ids)) {
                    Ok(true) => events.push(Event::Read),
                    Ok(false) => {}
                    Err(e) => eprintln!("chat: cannot keep what was read: {e}"),
                },
                Write::Cancel(peer, ids) => {
                    for id in ids {
                        match self.write(|s| s.cancel(&id, &self.my_key)) {
                            Ok(Cancel::Done) => events.push(Event::Cancelled { id }),
                            Ok(Cancel::Reached) => {
                                let (by, told) = self.read(|s| s.reached(&id, &self.my_key)).unwrap_or_default();
                                self.send_frame(peer, &frame(&Frame::Kept { id, by, told }));
                            }
                            Ok(Cancel::Marked | Cancel::NotOurs) => {}
                            Err(e) => eprintln!("chat: cannot take a message back: {e}"),
                        }
                    }
                }
                Write::Restore(id, by, told) => self.restore(&id, &by, told, events),
                Write::Pin(key, pq) => {
                    if let Err(e) = self.write(|s| s.pin_pq(&key, &pq)) {
                        eprintln!("chat: cannot keep a post-quantum key: {e}");
                    }
                }
            }
        }
    }

    /// Our message taken back as `id`, when it was here.
    fn taken_back(&self, id: &str) -> Option<Message> {
        self.read(|s| s.cancelled_message(id)).ok().flatten()
    }

    /// Our message `id`, taken back, reached someone all the same (`by`, `told`): it is here again.
    fn restore(&self, id: &str, by: &[String], told: bool, events: &mut Vec<Event>) {
        let back = self.write(|s| {
            let m = s.restore(id)?;
            for key in by {
                s.ack(id, key)?;
            }
            if told {
                s.told(id)?;
            }
            Ok::<_, String>(m)
        });
        match back {
            Ok(Some(msg)) => events.push(Event::Message { msg, live: false }),
            Ok(None) => {}
            Err(e) => eprintln!("chat: cannot give a message back: {e}"),
        }
    }

    /// A notification with our message `id` went to someone's phone: they may have read it, so it
    /// cannot be taken back any more.
    pub(crate) fn told(&self, id: &str) {
        let mut events = vec![];
        self.restore(id, &[], true, &mut events);
        self.flush(vec![], events);
    }

    pub fn my_key(&self) -> &str {
        &self.my_key
    }

    pub fn room(&self) -> &str {
        &self.room
    }

    /// The others who proved who they are and were let in (`admit`): (peer, key, name).
    pub fn peers(&self) -> Vec<(PeerId, String, String)> {
        self.proven().into_iter().filter(|(_, k, _)| *k != self.my_key).collect()
    }

    /// Our other devices here: members who proved our own key.
    pub fn devices(&self) -> Vec<PeerId> {
        self.proven().into_iter().filter(|(_, k, _)| *k == self.my_key).map(|(id, ..)| id).collect()
    }

    /// Since when this device is in voice or watching (ms; none: it is not), for our other ones:
    /// the last to start stays, the others leave (`Event::Busy`). `now`: by the person's hand just
    /// now; else it came back by itself, and `since` alone says who was last.
    pub fn set_busy(&self, since: Option<i64>, now: bool) {
        if std::mem::replace(&mut *self.busy.lock().unwrap(), since) != since {
            for peer in self.devices() {
                self.send_frame(peer, &frame(&Frame::Busy { since, now }));
            }
        }
    }

    /// Where the person is hidden, for our other devices: a phone goes the way of the PC. All of
    /// it each time; told on a change and to a device that comes.
    pub fn set_hidden_rooms(&self, rooms: &[HiddenRoom]) {
        let rooms = &rooms[..rooms.len().min(MAX_HIDDEN_ROOMS)];
        {
            let mut now = self.hidden_rooms.lock().unwrap();
            if *now == rooms {
                return;
            }
            *now = rooms.to_vec();
        }
        for peer in self.devices() {
            self.send_frame(peer, &frame(&Frame::Hidden { rooms: rooms.to_vec() }));
        }
    }

    /// The members the room does not show, as the server says (`protocol::PeerInfo::hidden`): what
    /// they get is not counted in `delivered` until they are seen here again. Called again now and
    /// then, not only on a change: one may be seen in another room. `listed`: every member the
    /// room has now. One who is not in it any more has left, and was not seen by that: hidden for
    /// as long as their link is still closing. True when others are hidden now than before.
    pub fn set_hidden(&self, mut ids: std::collections::HashSet<PeerId>, listed: &std::collections::HashSet<PeerId>) -> bool {
        let linked: Vec<PeerId> = self.inner.lock().unwrap().peers.keys().copied().collect();
        let changed = {
            let mut hidden = self.hidden.lock().unwrap();
            ids.extend(linked.into_iter().filter(|id| hidden.contains(id) && !listed.contains(id)));
            let changed = *hidden != ids;
            *hidden = ids;
            changed
        };
        let quiet = self.read(|s| s.quiet_keys()).unwrap_or_default();
        if quiet.is_empty() {
            return changed;
        }
        let here = self.proven();
        for key in quiet.iter().filter(|k| here.iter().any(|(_, h, _)| h == *k) && !self.is_hidden(k)) {
            let convs = [self.room.clone(), crate::dm_conv(&self.my_key, key)];
            match self.write(|s| s.unquiet(key, &convs)) {
                Ok(ids) => ids.into_iter().for_each(|id| (self.events)(Event::Delivered { count: self.delivered(&id), id })),
                Err(e) => eprintln!("chat: cannot count what came to a member: {e}"),
            }
        }
        changed
    }

    /// Whether the person with `key` is here only hidden (none of their devices is shown).
    pub fn is_hidden(&self, key: &str) -> bool {
        let here = self.proven();
        let hidden = self.hidden.lock().unwrap();
        let mut theirs = here.iter().filter(|(_, k, _)| k == key).peekable();
        theirs.peek().is_some() && theirs.all(|(id, ..)| hidden.contains(id))
    }

    /// Whether what is written to `conv` waits for someone (`set_waiting`).
    pub fn waits(&self, conv: &str) -> bool {
        self.waiting.lock().unwrap().contains(conv)
    }

    /// Whether member `id` is not shown (`set_hidden`); also one who is not let in yet.
    pub fn hides(&self, id: PeerId) -> bool {
        self.hidden.lock().unwrap().contains(&id)
    }

    /// The chats with people who have no link with us only because we are hidden from them: what
    /// is written there is kept, and they fetch it once we are shown.
    pub fn set_waiting(&self, convs: std::collections::HashSet<String>) {
        *self.waiting.lock().unwrap() = convs;
    }

    /// Something came to chat `conv` here: our other devices look whether they lack it.
    pub fn tell_devices(&self, conv: &str) {
        let now = (self.now)();
        let devices = self.devices();
        if devices.is_empty() || !self.allowed(conv, &self.my_key) {
            return;
        }
        let days = self.read(|s| s.days(conv, now.div_euclid(DAY_MS) - KEEP_DAYS)).unwrap_or_default();
        let text = frame(&Frame::Have { conv: conv.into(), days, reply: true });
        devices.into_iter().for_each(|p| self.send_frame(p, &text));
    }

    fn tell_ids(&self, ids: &[String], f: impl Fn(Vec<String>) -> Frame) {
        for peer in self.devices() {
            for ids in ids.chunks(IDS_PER_FRAME) {
                self.send_frame(peer, &frame(&f(ids.to_vec())));
            }
        }
    }

    /// How many messages of each chat are not read: (chat, count). Of every room, as the store is.
    pub fn unread(&self) -> Vec<(String, u32)> {
        self.read(|s| s.unread()).unwrap_or_default()
    }

    /// The person has chat `conv` in front of them: the messages of it that were not read until
    /// now, for our other devices in every room (`tell_read`).
    pub fn read_chat(&self, conv: &str) -> Vec<String> {
        let ids = self.read(|s| s.unread_ids(Some(conv))).unwrap_or_default();
        if ids.is_empty() {
            return ids;
        }
        if let Err(e) = self.write(|s| s.read(&ids)) {
            eprintln!("chat: cannot keep what was read: {e}");
        }
        ids
    }

    /// These messages were read here: for our other devices.
    pub fn tell_read(&self, ids: &[String]) {
        self.tell_ids(ids, |ids| Frame::Read { ids });
    }

    /// The last `n` messages of the others in `conv` are not read: what a version before
    /// 0.6.0-beta.3 counted.
    pub fn unread_last(&self, conv: &str, n: usize) {
        if let Err(e) = self.write(|s| s.unread_last(conv, &self.my_key, n)) {
            eprintln!("chat: cannot keep what is unread: {e}");
        }
    }

    /// Whether our message `id` can be taken back: nobody else has it, and no phone was told of it.
    pub fn can_cancel(&self, id: &str) -> bool {
        self.read(|s| s.reached(id, &self.my_key)).is_ok_and(|(by, told)| by.is_empty() && !told)
    }

    /// Takes back our message `id`, which nobody else has yet: it goes from here and from our
    /// other devices and is not sent any more. When it turns out that someone got it meanwhile, it
    /// is here again (`Event::Message`).
    pub fn cancel(&self, id: &str) -> Result<(), CancelError> {
        // One that is not here must not be marked: it could be anyone's.
        if !self.read(|s| s.get(&[id.to_string()])).map_err(CancelError::Store)?.iter().any(|m| m.author == self.my_key) {
            return Err(CancelError::NotOurs);
        }
        match self.write(|s| s.cancel(id, &self.my_key)).map_err(CancelError::Store)? {
            Cancel::Done => {
                (self.events)(Event::Cancelled { id: id.into() });
                Ok(())
            }
            Cancel::Reached => Err(CancelError::Reached),
            Cancel::Marked | Cancel::NotOurs => Err(CancelError::NotOurs),
        }
    }

    /// Our message `id` was taken back (`Event::Cancelled`): for our other devices.
    pub fn tell_cancelled(&self, id: &str) {
        self.tell_ids(&[id.to_string()], |ids| Frame::Cancel { ids });
    }

    /// Something of ours came to chat `conv` here from another device of ours: the others here,
    /// who may have no link with it, fetch it from us.
    pub fn pass_on(&self, conv: &str) {
        let now = (self.now)();
        let to: Vec<PeerId> = self.peers().into_iter().filter(|(p, key, _)| self.allowed(conv, key) && self.chat_goes(*p)).map(|(p, ..)| p).collect();
        if to.is_empty() || self.no_sync {
            return;
        }
        let days = self.read(|s| s.days(conv, now.div_euclid(DAY_MS) - KEEP_DAYS)).unwrap_or_default();
        let text = frame(&Frame::Have { conv: conv.into(), days, reply: false });
        to.into_iter().for_each(|p| self.send_frame(p, &text));
    }

    /// Everyone who proved who they are, our other devices too: (peer, key, name).
    pub fn proven(&self) -> Vec<(PeerId, String, String)> {
        let i = self.inner.lock().unwrap();
        let mut v: Vec<_> = i.peers.iter().filter(|(_, p)| p.admitted).map(|(id, p)| (*id, p.key.clone().unwrap_or_default(), p.name.clone())).collect();
        v.sort_by_key(|x| x.0);
        v
    }

    /// Our signature that we are the member `id` of this room, for the member `to`. It goes through
    /// the server, before any link, and names no key: only who knows ours can check it.
    pub fn sign_member(&self, id: PeerId, to: PeerId) -> String {
        self.me.sign(member(&self.room, id, to).as_bytes())
    }

    /// Whose signature `sig` (`sign_member`) is, from the member `id` the room shows as `name`, for
    /// us as `to`: of our own key, the ones known for that name here and those of who is let in now.
    /// For what is shown only: it proves nothing of a link, so it lets nobody in.
    pub fn signed_member(&self, id: PeerId, to: PeerId, name: &str, sig: &str) -> Option<String> {
        let mut keys = vec![self.my_key.clone()];
        let name = crate::files::name_key(name);
        if !name.is_empty() {
            keys.extend(self.read(|s| s.name_keys(&self.room, &name)).unwrap_or_default());
        }
        keys.extend(self.proven().into_iter().map(|(_, key, _)| key));
        let said = member(&self.room, id, to);
        keys.into_iter().find(|key| crate::model::verify_sig(key, said.as_bytes(), sig))
    }

    /// Tests only: a link `peer` opens, already proven as `key`'s.
    #[cfg(test)]
    pub(crate) fn prove_as(&self, peer: PeerId, key: &str) {
        self.link_open(peer);
        let mut i = self.inner.lock().unwrap();
        let p = i.peers.get_mut(&peer).unwrap();
        (p.proven, p.admitted, p.key) = (true, true, Some(key.into()));
    }

    /// These folded messages were looked at (`history_all`): not new once their author is known.
    pub fn looked_at(&self, ids: &[String]) {
        if let Err(e) = self.write(|s| s.read(ids)) {
            eprintln!("chat: cannot keep what was read: {e}");
        }
    }

    /// As `history`, with the folded ones, and whether each is: by someone nothing speaks for here,
    /// passed on by another member.
    pub fn history_all(&self, conv: &str, before: Option<i64>, limit: usize) -> Vec<(Message, bool)> {
        self.read(|s| s.list_all(conv, before, limit)).unwrap_or_default()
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
        self.read(|s| Ok::<_, String>(s.acks(id)?.saturating_sub(s.acked_by(id, &self.my_key)? as usize).saturating_sub(s.quiet_acks(id, &self.my_key)?))).unwrap_or(0)
    }

    /// Whether another device of ours has our message `id`: it gives it to whoever it meets.
    pub fn on_our_device(&self, id: &str) -> bool {
        self.read(|s| s.acked_by(id, &self.my_key)).unwrap_or(false)
    }

    /// Everyone who wrote what is kept here, as they are shown (`person_name`): (key, name).
    pub fn authors(&self) -> Vec<(String, String)> {
        let all = self.read(|s| s.authors()).unwrap_or_default();
        all.into_iter().map(|(key, name)| { let shown = self.person_name(&name, &key); (key, shown) }).collect()
    }

    /// Removes messages older than 30 days (at the start and once a day from `tick`).
    pub fn prune(&self) {
        let now = (self.now)();
        self.inner.lock().unwrap().last_prune = now;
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
        self.push_tick();
        let now = (self.now)();
        // A link whose other side never said its keys were made (`Frame::Ready`): its layer
        // failed there; said once (it stays out until the link is made anew).
        for (peer, p) in self.inner.lock().unwrap().peers.iter_mut() {
            if p.pending && p.pending_since > 0 && now - p.pending_since >= 20_000 {
                p.pending_since = 0;
                eprintln!("chat: {peer} never confirmed the post-quantum layer; the link is not taken");
            }
        }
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
                let keys: Vec<(PeerId, String)> = i.peers.iter().filter(|(_, p)| p.admitted).filter_map(|(id, p)| Some((*id, p.key.clone()?))).collect();
                for (id, key) in keys {
                    if let Some(p) = i.peers.get_mut(&id) {
                        p.let_go(now);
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

    /// Sends a direct connection's step (`Frame::Direct`) to the person whose proven key is
    /// `key`, on every device of theirs: a page takes no notice of it, and which one is the PC
    /// is not known here. False when nobody with that key is here.
    pub fn send_direct(&self, key: &str, what: &str, id: &str, text: &str) -> bool {
        let theirs: Vec<PeerId> = {
            let i = self.inner.lock().unwrap();
            i.peers.iter().filter(|(_, p)| p.admitted && p.key.as_deref() == Some(key)).map(|(id, _)| *id).collect()
        };
        let step = frame(&Frame::Direct { what: what.into(), id: id.into(), text: text.into() });
        for peer in &theirs {
            self.send_frame(*peer, &step);
        }
        !theirs.is_empty()
    }

    /// Asks the member `peer` for one picture of their stream (`Event::Still`); false when chat
    /// does not go both ways with them.
    pub fn ask_still(&self, peer: PeerId) -> bool {
        match self.inner.lock().unwrap().peers.get_mut(&peer).filter(|p| p.admitted) {
            Some(p) => p.still_wanted = true,
            None => return false,
        }
        self.send_frame(peer, &frame(&Frame::Still {}));
        true
    }

    /// Answers `Event::StillAsked`: our stream's picture (a JPEG in base64), taken `ms` ago.
    pub fn send_still(&self, peer: PeerId, ms: u64, jpeg: &str) {
        let may = self.inner.lock().unwrap().peers.get(&peer).is_some_and(|p| p.admitted);
        if may && jpeg.len() <= MAX_STILL {
            self.send_frame(peer, &frame(&Frame::Stilled { ms, jpeg: jpeg.into() }));
        }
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
        let pq_part: Option<serde_json::Value> = None;
        let my_digest = pq_digest(pq_part.as_ref());
        out.push((peer, frame(&Frame::Hello { key: self.my_key.clone(), name: self.name.lock().unwrap().clone(), nonce: nonce.clone(), v: 2, pq: pq_part })));
        i.peers.insert(
            peer,
            Peer {
                nonce,
                key: None,
                their_nonce: String::new(),
                name: String::new(),
                proven: false,
                sure: false,
                tags: vec![],
                their_said: String::new(),
                showed: 0,
                said: String::new(),
                shown: vec![],
                uninvited: false,
                by_user: false,
                admitted: false,
                missed: false,
                early: vec![],
                active: true,
                pending: false,
                pending_since: 0,
                my_digest,
                their_digest: String::new(),
                asked: HashSet::new(),
                asked_at: 0,
                rate: (0, 0),
                still_asked_at: 0,
                still_wanted: false,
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
        let _one_at_a_time = self.send_lock.lock().unwrap();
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

    /// Their proof's post-quantum part, both hellos having had one: with their ML-DSA signature
    /// good, the link's keys from both handshakes (sealed from here on, proven once their
    /// `Ready` comes). False: it did not hold, the link is not taken (never unsealed instead: a
    /// layer cut or broken on the way is not a way around it). A key other than the one kept
    /// for them, bound by the same Ed25519 key, takes its place (`Event::KeyChanged`).
    #[cfg(pq)]
    #[allow(clippy::too_many_arguments)]
    fn pq_on_proof(&self, peer: PeerId, p: &mut Peer, key: &str, pq: Option<&serde_json::Value>, pinned: Option<&Vec<u8>>, writes: &mut Vec<Write>, events: &mut Vec<Event>) -> bool {
        use crate::seal::{derive, transcript, unb64, PqProof};
        let Some(theirs) = p.pq.theirs.clone() else {
            eprintln!("chat: {peer}'s post-quantum part does not hold (its binding to its key): not taken");
            return false;
        };
        let (Some(mine), Some(eph), Some(my_ss)) = (p.pq.mine.clone(), p.pq.eph.clone(), p.pq.ss.clone()) else { return false };
        let Some((ct, sig)) = pq.and_then(|v| serde_json::from_value::<PqProof>(v.clone()).ok()).and_then(|q| Some((unb64(&q.ct)?, unb64(&q.sig)?))) else {
            eprintln!("chat: {peer} sent no post-quantum proof after its hello had the layer: not taken");
            return false;
        };
        let Some((x, _, id)) = theirs.bytes() else { return false };
        if !crate::pq::verify(&id, &transcript(key, &self.my_key, &theirs, &mine, &ct, &p.nonce), &sig) {
            eprintln!("chat: {peer}'s post-quantum proof does not hold: not taken");
            return false;
        }
        let (Ok(x_ss), Ok(their_ss)) = (eph.agree(&x), eph.decapsulate(&ct)) else {
            eprintln!("chat: {peer}'s post-quantum secrets did not come out: not taken");
            return false;
        };
        // Our own other device: by the nonces, as the keys are one.
        let me_lo = if self.my_key == key { p.nonce < p.their_nonce } else { self.my_key.as_str() < key };
        let keys = if me_lo { derive(&x_ss, &my_ss, &their_ss, &mine, &theirs, true) } else { derive(&x_ss, &their_ss, &my_ss, &theirs, &mine, false) };
        match pinned {
            Some(old) if *old == id => {}
            Some(old) if !old.is_empty() => {
                eprintln!("chat: {peer}'s post-quantum key changed (bound by the same key): kept in place of the old one");
                writes.push(Write::Pin(key.to_string(), id));
                events.push(Event::KeyChanged { key: key.to_string(), name: p.name.clone() });
            }
            _ => writes.push(Write::Pin(key.to_string(), id)),
        }
        self.seal.set(peer, keys);
        eprintln!("chat: link with {peer} sealed (post-quantum)");
        true
    }

    /// Their proof held (and, with the layer, their `Ready` came): one whose key is trusted is
    /// let in at once, unless the app does that (`admit_by_app`); another waits for `admit`.
    #[allow(clippy::too_many_arguments)]
    fn proven_now(&self, peer: PeerId, p: &mut Peer, now: i64, out: &mut Vec<(PeerId, String)>, events: &mut Vec<Event>, later: &mut Vec<Later>, writes: &mut Vec<Write>) {
        let key = p.key.clone().unwrap_or_default();
        p.proven = true;
        p.pending = false;
        // The keys known for this name here: the first one seen is kept; another one is not
        // trusted until the user says so (a store error counts as not trusted). The name as
        // compared (`name_key`): "Bob" with a zero-width space, in other case or with a
        // Cyrillic "о" is the same name (round 7 of the review); an empty one is never trusted.
        let name = crate::files::name_key(&p.name);
        let own = key == self.my_key;
        // (Looked at now: a secret may have come since their proof.)
        let (shown, sure) = self.shows(p);
        p.sure = sure;
        let mut uninvited = false;
        let trusted = own || !name.is_empty()
            && match self.read(|s| s.name_keys(&self.room, &name)) {
                Ok(keys) if keys.is_empty() => {
                    // Seen for the first time: they wait for the user, unless
                    // they came by an invite, their key was here before under another name or the
                    // user compared it. (A room with no secret yet takes them as it always did.)
                    let known = shown || self.read(|s| Ok::<_, String>(s.secrets(&self.room)?.is_empty() || s.knows_key(&self.room, &key)? || s.verified()?.contains(&key))).unwrap_or(false);
                    if known {
                        writes.push(Write::NameKey(name.clone(), key.clone()));
                    }
                    uninvited = !known;
                    known
                }
                Ok(keys) => keys.contains(&key),
                Err(_) => false,
            };
        if uninvited {
            eprintln!("chat: {peer} is new here and came without this room's invite; its chat, files and media wait for the user");
        } else if !trusted {
            eprintln!("chat: {peer} proved a key that is not the one known for its name here; its chat, files and media wait for the user");
        }
        p.uninvited = uninvited;
        events.push(Event::Peer { peer, key: key.clone(), name: p.name.clone(), trusted, uninvited });
        // (They changed since our proof went.)
        let secrets = self.read(|s| s.secrets(&self.room)).unwrap_or_default();
        self.show(peer, p, &secrets, out);
        if trusted && !self.by_app.load(std::sync::atomic::Ordering::SeqCst) {
            later.push(Later::PeerBack(key.clone()));
            self.let_in(peer, p, &key, now, out);
        }
    }

    /// Whether a hello with our key has our ML-DSA key too, as a device with our profile does.
    fn own_pq(&self, pq: Option<&serde_json::Value>) -> bool {
        #[cfg(pq)]
        if let Some(mine) = self.me.pq_public() {
            return pq.and_then(|v| v["id"].as_str()).is_some_and(|id| id == crate::seal::b64(&mine));
        }
        let _ = pq;
        true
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
        // Our own other device has all we have.
        if key == self.my_key {
            return conv.starts_with("room:") || dm_keys(conv).is_some_and(|(a, b)| a == key || b == key);
        }
        conv == self.room || conv == dm_conv(&self.my_key, key) || (self.leak_dm && dm_keys(conv).is_some())
    }

    fn haves(&self, peer: PeerId, key: &str, now: i64, reply: bool, out: &mut Vec<(PeerId, String)>) {
        if self.no_sync || !self.chat_goes(peer) {
            return;
        }
        let since = now.div_euclid(DAY_MS) - KEEP_DAYS;
        let convs = if key == self.my_key {
            // First what was taken back: it is not asked for or given then.
            let (gone, unread) = self.read(|s| (s.all_cancelled(), s.unread_ids(None)));
            out.extend(gone.unwrap_or_default().chunks(IDS_PER_FRAME).map(|ids| (peer, frame(&Frame::Cancel { ids: ids.to_vec() }))));
            out.extend(unread.unwrap_or_default().chunks(IDS_PER_FRAME).map(|ids| (peer, frame(&Frame::Unread { ids: ids.to_vec() }))));
            let kept = self.read(|s| s.convs()).unwrap_or_default();
            kept.into_iter().map(|(c, _)| c).filter(|c| self.allowed(c, key)).collect()
        } else {
            vec![self.room.clone(), dm_conv(&self.my_key, key)]
        };
        for conv in convs {
            let days = self.read(|s| s.days(&conv, since)).unwrap_or_default();
            out.push((peer, frame(&Frame::Have { conv, days, reply })));
        }
    }

    /// The time of a new message of ours in `conv`: `now`, or just after our last one there when
    /// that has the same (a file and the text behind it can be sent within a millisecond). Of one
    /// time they stood in any order. Not after one much later: the clock was set back.
    fn after_our_last(&self, conv: &str, now: i64) -> i64 {
        let last = self.read(|s| s.list(conv, None, 1)).unwrap_or_default().pop();
        last.filter(|m| m.author == self.my_key && (now..now + 1000).contains(&m.ts)).map_or(now, |m| m.ts + 1)
    }

    /// Sends a new message to chat `conv` (the room's, or a private one with a member).
    pub fn send(&self, conv: &str, text: &str, reply_to: Option<String>) -> Result<Message, SendError> {
        self.send_with(conv, text, reply_to, vec![])
    }

    /// `send` with link previews (`Embed`, made by the caller).
    pub fn send_with(&self, conv: &str, text: &str, reply_to: Option<String>, embeds: Vec<crate::model::Embed>) -> Result<Message, SendError> {
        self.send_full(conv, text, reply_to, embeds, vec![], false)
    }

    /// `send_with` and file references (`share` makes them). `later`: also with nobody here to
    /// take it, they fetch it once they are.
    pub(crate) fn send_full(&self, conv: &str, text: &str, reply_to: Option<String>, embeds: Vec<crate::model::Embed>, files: Vec<crate::model::FileRef>, later: bool) -> Result<Message, SendError> {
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
        let now = self.after_our_last(conv, (self.now)());
        let mut msg = self.me.write_with(conv, &self.name.lock().unwrap(), now, text, reply_to, embeds);
        if !files.is_empty() {
            msg = self.me.write_files(msg, files);
        }
        if msg.verify().is_err() {
            return Err(SendError::TooBig);
        }
        let f = frame(&Frame::Msg { m: msg.clone(), live: true, folded: false });
        if f.len() > MAX_FRAME {
            return Err(SendError::TooBig);
        }
        let own = |p: &Peer| p.key.as_ref() == Some(&self.my_key);
        let to = |i: &Inner| -> Vec<PeerId> { i.peers.iter().filter(|(_, p)| p.admitted && (other.is_none() || self.leak_dm || p.key == other || own(p))).map(|(id, _)| *id).filter(|id| self.chat_goes(*id)).collect() };
        let nobody = |i: &Inner| !i.peers.iter().any(|(id, p)| p.admitted && !own(p) && (other.is_none() || self.leak_dm || p.key == other) && self.chat_goes(*id));
        // Kept before it goes out (an ack finds it), out of the lock; who gets it is taken
        // after that: one let in meanwhile either is among them or its catch-up (`haves`,
        // read after it was let in) already has it.
        // Nobody here: for the phones of who is away, when they told where to notify them.
        if !later && nobody(&self.inner.lock().unwrap()) && !self.push_reaches(conv) && !self.waits(conv) {
            return Err(SendError::NobodyOnline);
        }
        self.write(|s| s.add(&msg)).map_err(SendError::Store)?;
        let to = to(&self.inner.lock().unwrap());
        self.flush(to.into_iter().map(|p| (p, f.clone())).collect(), vec![Event::Message { msg: msg.clone(), live: true }]);
        self.push_message(&msg);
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
                    self.on_opened(peer, f, true, String::new());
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
        // The link's binding, read before the engine's lock (it asks the links).
        let bind = if matches!(f, Frame::Hello { .. } | Frame::Proof { .. }) { self.binding_of(peer) } else { String::new() };
        self.on_opened(peer, f, false, bind);
    }

    /// A frame as it came (unsealed links) or opened (sealed ones).
    fn on_opened(&self, peer: PeerId, f: Frame, sealed: bool, bind: String) {
        let now = (self.now)();
        let (mut out, mut events, mut later, mut writes) = (vec![], vec![], vec![], vec![]);
        {
            let mut i = self.inner.lock().unwrap();
            // A link starts with a hello. Anything else from someone unknown is of a link closed
            // while it was on its way here: taken, it left a peer behind, and the next link then
            // sent no hello of ours (`ensure_peer`), so they never knew us.
            if !matches!(f, Frame::Hello { .. }) && !i.peers.contains_key(&peer) {
                return;
            }
            self.ensure_peer(&mut i, peer, &mut out);
            self.handle(&mut i, peer, f, sealed, &bind, now, &mut out, &mut events, &mut later, &mut writes);
        }
        // Out of the lock, but before the frames and events go out, as it was under it: an ack
        // goes once the message is kept, the UI is told of what it can read already, and this
        // link's next frame (on this same thread) sees it.
        self.apply(writes, &mut events);
        self.flush(out, events);
        for l in later {
            match l {
                Later::Fget(p, key, file, owner, xfer, offset, rate) => self.on_fget(p, &key, &file, owner, xfer, offset, rate),
                Later::Frate(p, xfer, rate) => self.on_frate(p, xfer, rate),
                Later::Fstop(p, xfer) => self.on_fstop(p, xfer),
                Later::Ferr(p, xfer, why) => self.on_ferr(p, xfer, &why),
                Later::PeerBack(key) => {
                    self.unfold(&key);
                    self.files_peer_back(&key);
                }
                Later::LookAgain(p) => self.look_again(Some(p)),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle(&self, i: &mut Inner, peer: PeerId, f: Frame, sealed: bool, bind: &str, now: i64, out: &mut Vec<(PeerId, String)>, events: &mut Vec<Event>, later: &mut Vec<Later>, writes: &mut Vec<Write>) {
        let p = i.peers.get_mut(&peer).expect("ensured");
        if let Frame::Hello { key, name, nonce, v, pq } = f {
            if key.len() != 64 || nonce.len() > 64 {
                return;
            }
            // Our own key: another device of ours, or our own hello sent back to us.
            if key == self.my_key && (nonce == p.nonce || !self.own_pq(pq.as_ref())) {
                eprintln!("chat: {peer} says it is us and is not another device of ours; not taken");
                return;
            }
            if v < 2 {
                eprintln!("chat: {peer} said hello as a version before 0.5; not taken");
                events.push(Event::TooOld { peer });
                return;
            }
            // One hello a link: a second one (never sent by us) would make our nonce and
            // one-time keys serve twice and drop the link's keys under frames still sealed.
            if p.key.is_some() {
                eprintln!("chat: {peer} said hello again on the same link; ignored");
                return;
            }
            #[cfg(pq)]
            self.seal.clear(peer);
            p.their_digest = pq_digest(pq.as_ref());
            #[cfg(pq)]
            let proof_pq = self.pq_on_hello(p, &key, &nonce, pq);
            #[cfg(not(pq))]
            let proof_pq = {
                let _ = pq;
                None
            };
            // Not over a link whose certificates are not checked (its proof would name nothing).
            if bind.is_empty() && self.binding.get().is_some() {
                eprintln!("chat: {peer} said hello before its link's certificates were checked; no proof sent");
                // Its one hello on this link was this one (a second is not taken: round 6).
                p.key = Some(key);
                p.name = crate::files::shown_name(&name);
                return;
            }
            p.their_nonce = nonce.clone();
            let said = link_v2(&nonce, &self.my_key, &key, &p.my_digest, bind);
            let sig = self.me.sign(said.as_bytes());
            p.shown = self.read(|s| s.secrets(&self.room)).unwrap_or_default();
            let room = p.shown.iter().map(|s| crate::secret::tag(s, &self.room, &said)).collect();
            p.said = said;
            p.key = Some(key);
            // Shown without invisible or direction characters (round 7 of the review).
            p.name = crate::files::shown_name(&name);
            p.proven = false;
            (p.sure, p.uninvited, p.by_user) = (false, false, false);
            p.admitted = false;
            p.missed = false;
            p.early.clear();
            p.pending = false;
            out.push((peer, frame(&Frame::Proof { sig, v: 2, pq: proof_pq, room })));
            return;
        }
        if let Frame::Proof { sig, v, pq, room } = &f {
            let Some(key) = p.key.clone() else { return };
            if p.proven || p.pending {
                return;
            }
            // What we know of them: nothing (never seen), an empty key (seen
            // with no layer: macOS) or their ML-DSA key (seen with the layer).
            let pinned = self.read(|s| s.pinned_pq(&key)).ok().flatten();
            // No binding here (the link's certificates not checked): no proof can hold, and it
            // says nothing of anyone in between (round 5 of the review).
            if bind.is_empty() && self.binding.get().is_some() {
                eprintln!("chat: {peer}'s proof came before its link's certificates were checked; not taken");
                return;
            }
            let said = link_v2(&p.nonce, &key, &self.my_key, &p.their_digest, bind);
            if *v < 2 || !verify_sig(&key, said.as_bytes(), sig) {
                eprintln!("chat: {peer} did not prove its key; ignored");
                // One that does not hold here: someone in between.
                events.push(Event::InBetween { peer, key: key.clone(), name: p.name.clone() });
                return;
            }
            p.tags = room.iter().take(crate::secret::MAX_SECRETS).cloned().collect();
            p.their_said = said;
            let pinned_layer = pinned.as_ref().filter(|k| !k.is_empty());
            let they_have = !p.their_digest.is_empty();
            if pinned_layer.is_some() && !they_have {
                eprintln!("chat: {peer} came without the post-quantum layer it had before; not taken");
                return;
            }
            // Theirs is kept, ours is not here now (a key that did not load): not without it
            // either (round 2 of the 0.5 review: a link in between would read it then).
            #[cfg(pq)]
            if pinned_layer.is_some() && p.pq.mine.is_none() {
                eprintln!("chat: {peer} has the post-quantum layer and ours is off; not taken");
                return;
            }
            // Both with the layer: it must hold (sealed, proven once their `Ready` comes).
            #[cfg(pq)]
            if p.pq.mine.is_some() && they_have {
                if self.pq_on_proof(peer, p, &key, pq.as_ref(), pinned_layer, writes, events) {
                    p.pending = true;
                    p.pending_since = now;
                    out.push((peer, frame(&Frame::Ready {})));
                }
                return;
            }
            let _ = pq;
            // Seen, with no layer between us.
            if pinned.is_none() {
                writes.push(Write::Pin(key.clone(), vec![]));
            }
            self.proven_now(peer, p, now, out, events, later, writes);
            return;
        }
        if let Frame::Ready {} = f {
            // Only sealed (with the keys both sides made): their side of the layer held too.
            if sealed && p.pending {
                self.proven_now(peer, p, now, out, events, later, writes);
            }
            return;
        }
        if let Frame::Invited { room } = f {
            let tags: Vec<String> = room.into_iter().take(crate::secret::MAX_SECRETS).collect();
            // (Each is looked up in the store, and anyone with the code may send them.)
            if p.proven && p.tags != tags && p.showed < MAX_SHOWN {
                p.showed += 1;
                p.tags = tags;
                later.push(Later::LookAgain(peer));
            }
            return;
        }
        if !p.admitted {
            if matches!(f, Frame::Here { .. } | Frame::Push { .. } | Frame::Secrets { .. } | Frame::Busy { .. } | Frame::Hidden { .. } | Frame::Read { .. } | Frame::Unread { .. } | Frame::Cancel { .. } | Frame::Kept { .. }) {
                // What is of now only: the last word counts, however many came before it.
                p.early.retain(|e| match (e, &f) {
                    (Frame::Here { .. }, Frame::Here { .. }) | (Frame::Busy { .. }, Frame::Busy { .. }) => false,
                    (Frame::Push { device: a, .. }, Frame::Push { device: b, .. }) => a != b,
                    _ => true,
                });
                if p.proven && p.early.len() < MAX_EARLY {
                    p.early.push(f);
                }
                return;
            }
            // Of now only: nothing to ask for again later.
            if matches!(f, Frame::Still {} | Frame::Stilled { .. }) {
                return;
            }
            p.missed = true;
            // A file asked for by one who waits to be let in: asked again by itself later.
            if let (true, Frame::Fget { xfer, .. }) = (p.proven, &f) {
                out.push((peer, frame_ferr(*xfer, crate::files::BUSY)));
            }
            return;
        }
        let key = p.key.clone().unwrap_or_default();
        match f {
            Frame::Direct { what, id, text } => {
                if DIRECT_KINDS.contains(&what.as_str()) && !id.is_empty() && id.len() <= 32 && text.len() <= MAX_DIRECT_TEXT {
                    events.push(Event::Direct { peer, key, name: p.name.clone(), what, id, text });
                }
            }
            Frame::Still {} => {
                if now - p.still_asked_at >= STILL_EVERY_MS {
                    p.still_asked_at = now;
                    events.push(Event::StillAsked { peer });
                }
            }
            // Only one that was asked for, once.
            Frame::Stilled { ms, jpeg } => {
                if std::mem::take(&mut p.still_wanted) && jpeg.len() <= MAX_STILL {
                    events.push(Event::Still { peer, ms, jpeg });
                }
            }
            Frame::Push { device, to } => {
                let holds = to.as_ref().is_none_or(|t| t.holds()) && (1..=32).contains(&device.len());
                if holds {
                    writes.push(Write::Push(key, device, to));
                }
            }
            Frame::Here { active } => p.active = active,
            Frame::Secrets { secrets } => {
                let secrets: Vec<String> = secrets.iter().take(crate::secret::MAX_SECRETS).filter_map(|s| crate::secret::parse_secret(s)).collect();
                writes.push(Write::Secrets(secrets, self.word_of(p)));
            }
            Frame::Busy { since, now } => {
                if key == self.my_key {
                    events.push(Event::Busy { peer, since, now });
                }
            }
            // Only our own devices say these.
            Frame::Hidden { .. } | Frame::Read { .. } | Frame::Unread { .. } | Frame::Cancel { .. } | Frame::Kept { .. } if key != self.my_key => {}
            Frame::Hidden { mut rooms } => {
                rooms.truncate(MAX_HIDDEN_ROOMS);
                rooms.retain(|r| !r.room.is_empty() && r.room.len() <= 256);
                events.push(Event::Hidden { rooms });
            }
            Frame::Read { mut ids } => {
                ids.truncate(IDS_PER_FRAME);
                ids.retain(|id| id.len() == 32);
                writes.push(Write::Read(ids));
            }
            Frame::Unread { mut ids } => {
                ids.truncate(IDS_PER_FRAME);
                let ids = self.read(|s| s.read_of(&ids)).unwrap_or_default();
                if !ids.is_empty() {
                    out.push((peer, frame(&Frame::Read { ids })));
                }
            }
            Frame::Cancel { mut ids } => {
                ids.truncate(IDS_PER_FRAME);
                ids.retain(|id| id.len() == 32);
                writes.push(Write::Cancel(peer, ids));
            }
            Frame::Kept { id, by, told } => {
                if self.read(|s| s.cancelled(std::slice::from_ref(&id))).is_ok_and(|v| !v.is_empty()) {
                    // Never here itself: fetched from there.
                    if self.taken_back(&id).is_none() && p.asked.len() < MAX_ASKED {
                        p.asked.insert(id.clone());
                        p.asked_at = now;
                        out.push((peer, frame(&Frame::Get { ids: vec![id.clone()] })));
                    }
                    writes.push(Write::Restore(id, by, told));
                }
            }
            Frame::Msg { m, live, folded } => {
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
                } else {
                    p.asked_at = now;
                }
                if !self.allowed(&m.conv, &key) || m.ts < now - KEEP_DAYS * DAY_MS || m.ts > now + AHEAD_MS {
                    return;
                }
                if let Err(e) = m.verify() {
                    eprintln!("chat: a message from {peer} refused: {e}");
                    return;
                }
                // Shown under that name: only the one its sender proved. (Our other device may be
                // under another one, and a synced one older than a name's change; how it is shown: `name_shown`.)
                if live && key != self.my_key && crate::files::name_key(&m.name) != crate::files::name_key(&p.name) {
                    eprintln!("chat: a message from {peer} refused: not the name it proved");
                    return;
                }
                // One of theirs caught up on too: it waited for us there.
                if live || (m.author == key && m.ts > now - DAY_MS) {
                    out.push((peer, frame(&Frame::Ack { id: m.id.clone() })));
                }
                // Kept (and told) in `apply`, out of the lock. Two members' copies of one
                // message: the store keeps one (INSERT OR IGNORE), told once.
                let who = |p: &Peer| p.proven && p.key.as_ref() == Some(&m.author);
                let author = match () {
                    () if key == self.my_key && folded => Author::Doubted,
                    () if m.author == key || key == self.my_key || m.author == self.my_key => Author::Known,
                    () if i.peers.values().any(|p| who(p) && p.admitted) => Author::Known,
                    () if i.peers.values().any(who) => Author::Doubted,
                    () => Author::Unmet,
                };
                writes.push(Write::Add(m, live, author));
            }
            // (Our own other device is not one more it came to: `delivered`.)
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
                    } else {
                        writes.push(Write::AckDay(conv.clone(), d.day, key.clone()));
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
                let mut missing: Vec<String> = ids.into_iter().filter(|id| id.len() == 32 && !have.contains(id)).take(IDS_PER_FRAME).collect();
                let gone = self.read(|s| s.cancelled(&missing)).unwrap_or_default();
                if !gone.is_empty() {
                    if key == self.my_key {
                        // It has not heard, or knows better (`Kept`).
                        missing.retain(|id| !gone.contains(id));
                        out.push((peer, frame(&Frame::Cancel { ids: gone })));
                    } else {
                        // They have what we took back: it came to them before that.
                        for id in gone {
                            if self.taken_back(&id).is_some() {
                                missing.retain(|m| *m != id);
                            }
                            writes.push(Write::Restore(id, vec![key.clone()], false));
                        }
                    }
                }
                let ours: Vec<PeerId> = i.peers.iter().filter(|(_, p)| p.admitted && key != self.my_key && p.key.as_ref() == Some(&self.my_key)).map(|(id, _)| *id).collect();
                let p = i.peers.get_mut(&peer).expect("ensured");
                // Bounded: a member could send "ids" frames without end, each adding up to a
                // thousand made-up ids here (review 2026-12-02).
                // At the bound nothing more is asked now (the rest at the next resync).
                p.let_go(now);
                if p.asked.len() >= MAX_ASKED {
                    return;
                }
                // Another device of ours may have had them, and read them. (Only what is new, and
                // within the bound: a member's made-up ids are not passed on without end.)
                // What is on its way is not asked for again (each message of a big catch-up came
                // twice when a "have" came meanwhile).
                missing.retain(|id| !p.asked.contains(id));
                if !missing.is_empty() {
                    out.extend(ours.into_iter().map(|p| (p, frame(&Frame::Unread { ids: missing.clone() }))));
                    p.asked_at = now;
                }
                for chunk in missing.chunks(GET_PER_FRAME) {
                    p.asked.extend(chunk.iter().cloned());
                    out.push((peer, frame(&Frame::Get { ids: chunk.to_vec() })));
                }
            }
            Frame::Get { ids } => {
                let ids = &ids[..ids.len().min(GET_PER_FRAME)];
                if key == self.my_key {
                    // Before the messages: they are not new there for a moment.
                    let ids = self.read(|s| s.read_of(ids)).unwrap_or_default();
                    if !ids.is_empty() {
                        out.push((peer, frame(&Frame::Read { ids })));
                    }
                }
                let folded = if key == self.my_key { self.read(|s| s.folded(ids)).unwrap_or_default() } else { vec![] };
                for m in self.read(|s| s.get(ids)).unwrap_or_default() {
                    if self.allowed(&m.conv, &key) {
                        let folded = folded.contains(&m.id);
                        out.push((peer, frame(&Frame::Msg { m, live: false, folded })));
                    }
                }
            }
            Frame::Fget { file, xfer, offset, rate, owner } => later.push(Later::Fget(peer, key, file, owner, xfer, offset, rate)),
            Frame::Frate { xfer, rate } => later.push(Later::Frate(peer, xfer, rate)),
            Frame::Fstop { xfer } => later.push(Later::Fstop(peer, xfer)),
            Frame::Ferr { xfer, why } => later.push(Later::Ferr(peer, xfer, why)),
            Frame::Hello { .. } | Frame::Proof { .. } | Frame::Sealed { .. } | Frame::Ready {} | Frame::Invited { .. } => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::room_conv;
    use crate::store::SqliteStore;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::Arc;

    /// A frame of a link that closed while the frame was on its way leaves no peer behind: the
    /// next link says hello.
    #[test]
    fn a_late_frame_of_a_closed_link_is_dropped() {
        let sent: Arc<Mutex<Vec<String>>> = Arc::default();
        let s2 = sent.clone();
        let e = Engine::new(Identity::generate(), "A", room_conv("r"), Box::new(SqliteStore::memory().unwrap()), move |_, t| s2.lock().unwrap().push(t.to_string()), |_| {});
        let hellos = || sent.lock().unwrap().iter().filter(|t| t.contains("\"k\":\"hello\"")).count();
        e.link_open(2);
        assert_eq!(hellos(), 1);
        e.link_closed(2);
        e.on_frame(2, &frame(&Frame::Get { ids: vec![] }));
        assert_eq!(hellos(), 1, "nobody is there to say hello to");
        e.link_open(2);
        assert_eq!(hellos(), 2, "the new link says hello");
    }

    /// Engines on an in-memory network: frames queue up and are delivered by `pump`.
    pub(crate) struct Net {
        queue: Arc<Mutex<VecDeque<(PeerId, PeerId, String)>>>,
        pub(crate) engines: HashMap<PeerId, Arc<Engine>>,
        events: HashMap<PeerId, Arc<Mutex<Vec<Event>>>>,
        links: HashSet<(PeerId, PeerId)>,
        pub(crate) clock: Arc<AtomicI64>,
        /// Every frame delivered.
        log: Mutex<Vec<String>>,
    }

    impl Net {
        pub(crate) fn new() -> Self {
            Self { queue: Arc::default(), engines: HashMap::new(), events: HashMap::new(), links: HashSet::new(), clock: Arc::new(AtomicI64::new(20_000 * DAY_MS + 3_600_000)), log: Mutex::default() }
        }

        pub(crate) fn add(&mut self, id: PeerId, name: &str, room: &str, store: SqliteStore, me: Identity) {
            let (q, ev, clock) = (self.queue.clone(), Arc::new(Mutex::new(vec![])), self.clock.clone());
            let ev2 = ev.clone();
            let e = Engine::with_clock(me, name, room_conv(room), Box::new(store), move |to, f| q.lock().unwrap().push_back((id, to, f.to_string())), move |e| ev2.lock().unwrap().push(e), move || clock.load(Ordering::SeqCst));
            // Each link its own binding, the same on both its ends (as both DTLS fingerprints).
            e.set_binding(move |peer| Some(format!("{}-{}", id.min(peer), id.max(peer))));
            self.engines.insert(id, Arc::new(e));
            self.events.insert(id, ev);
        }

        pub(crate) fn link(&mut self, a: PeerId, b: PeerId) {
            self.links.insert((a.min(b), a.max(b)));
            self.engines[&a].link_open(b);
            self.engines[&b].link_open(a);
            self.pump();
        }

        pub(crate) fn unlink(&mut self, a: PeerId, b: PeerId) {
            self.links.remove(&(a.min(b), a.max(b)));
            self.engines[&a].link_closed(b);
            self.engines[&b].link_closed(a);
        }

        pub(crate) fn pump(&self) {
            loop {
                let next = self.queue.lock().unwrap().pop_front();
                let Some((from, to, f)) = next else { break };
                if self.links.contains(&(from.min(to), from.max(to))) {
                    self.log.lock().unwrap().push(f.clone());
                    self.engines[&to].on_frame(from, &f);
                }
            }
        }

        pub(crate) fn texts(&self, id: PeerId, conv: &str) -> Vec<String> {
            self.engines[&id].history(conv, None, 1000).into_iter().map(|m| m.text).collect()
        }
    }

    /// Takes back `id` on `e` as the app does: told to our devices here.
    fn take_back(n: &Net, id: PeerId, m: &Message) -> Result<(), CancelError> {
        let r = n.engines[&id].cancel(&m.id);
        if r.is_ok() {
            n.engines[&id].tell_cancelled(&m.id);
        }
        n.pump();
        r
    }

    #[test]
    fn what_nobody_has_is_taken_back_on_both_devices_and_never_sent() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob, phone) = (n.engines[&1].clone(), n.engines[&2].clone(), n.engines[&3].clone());
        let room = room_conv("r");
        n.link(1, 3);
        let write = |text: &str| {
            // Each its own time: they are listed by it.
            n.clock.fetch_add(1, Ordering::SeqCst);
            let m = phone.share_page_files(&room, text, None, vec![], true).unwrap();
            n.pump();
            m
        };
        let (one, two, three) = (write("one"), write("two"), write("three"));
        assert_eq!(n.texts(1, &room), ["one", "two", "three"]);
        assert!(phone.can_cancel(&one.id), "our PC having it is nobody else");
        assert_eq!(take_back(&n, 3, &one), Ok(()));
        assert_eq!((n.texts(1, &room), n.texts(3, &room)), (vec!["two".to_string(), "three".into()], vec!["two".to_string(), "three".into()]));
        assert!(n.events[&1].lock().unwrap().contains(&Event::Cancelled { id: one.id.clone() }));
        assert!(phone.search(&crate::Search { text: "one".into(), ..Default::default() }, 9).is_empty());
        assert_eq!(take_back(&n, 3, &one), Err(CancelError::NotOurs), "once");
        // The PC was off then: it hears of it once it is back, before it gives it to anyone.
        n.unlink(1, 3);
        assert_eq!(take_back(&n, 3, &two), Ok(()));
        assert!(n.texts(1, &room).contains(&"two".into()));
        n.link(1, 3);
        assert_eq!((n.texts(1, &room), n.texts(3, &room)), (vec!["three".to_string()], vec!["three".to_string()]));
        n.link(1, 2);
        n.link(2, 3);
        n.clock.fetch_add(RESYNC_MS, Ordering::SeqCst);
        [&pc, &bob, &phone].iter().for_each(|e| e.tick());
        n.pump();
        for id in 1..=3 {
            assert_eq!(n.texts(id, &room), ["three"]);
        }
        assert_eq!((phone.can_cancel(&three.id), take_back(&n, 3, &three)), (false, Err(CancelError::Reached)));
        assert_eq!(take_back(&n, 2, &three), Err(CancelError::NotOurs));
    }

    #[test]
    fn what_someone_got_meanwhile_is_here_again() {
        let mut n = ann_twice(Identity::generate());
        let (pc, phone) = (n.engines[&1].clone(), n.engines[&3].clone());
        let room = room_conv("r");
        // Bob has it from the PC, and the phone does not know.
        n.link(1, 3);
        let m = phone.share_page_files(&room, "by the pc", None, vec![], true).unwrap();
        n.pump();
        n.link(1, 2);
        assert_eq!((n.texts(2, &room), phone.delivered(&m.id)), (vec!["by the pc".to_string()], 0));
        assert_eq!(take_back(&n, 3, &m), Ok(()));
        assert_eq!((n.texts(3, &room), n.texts(1, &room)), (vec!["by the pc".to_string()], vec!["by the pc".to_string()]));
        assert_eq!((phone.delivered(&m.id), phone.can_cancel(&m.id)), (1, false), "said to be with him");
        // On its way to him when it is taken back: his ack comes after.
        let m = pc.send(&room, "on its way", None).unwrap();
        assert_eq!(take_back(&n, 1, &m), Ok(()));
        assert_eq!((n.texts(1, &room).len(), pc.delivered(&m.id)), (2, 1));
        pc.tell_devices(&room);
        n.pump();
        assert_eq!(n.texts(3, &room).len(), 2, "the phone, told to take it back, too");
        // He has it from the PC, which is off; the phone hears it from him.
        n.unlink(1, 2);
        let m = pc.share_page_files(&room, "from him", None, vec![], true).unwrap();
        n.pump();
        n.unlink(1, 3);
        n.link(1, 2);
        n.unlink(1, 2);
        assert_eq!(take_back(&n, 3, &m), Ok(()));
        n.link(2, 3);
        assert_eq!((n.texts(3, &room).len(), phone.delivered(&m.id)), (3, 1));
    }

    #[test]
    fn a_message_never_here_that_is_kept_there_is_fetched() {
        let mut n = ann_twice(Identity::generate());
        let (pc, phone) = (n.engines[&1].clone(), n.engines[&3].clone());
        let room = room_conv("r");
        let m = pc.share_page_files(&room, "kept", None, vec![], true).unwrap();
        // The phone heard of taking it back only, and the PC gave it to Bob after.
        phone.write(|s| s.cancel(&m.id, phone.my_key())).unwrap();
        n.link(1, 2);
        n.link(1, 3);
        assert_eq!((n.texts(3, &room), phone.delivered(&m.id)), (vec!["kept".to_string()], 1));
        assert_eq!(n.texts(1, &room), ["kept"]);
    }

    #[test]
    fn read_on_one_device_is_read_on_the_other() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob, phone) = (n.engines[&1].clone(), n.engines[&2].clone(), n.engines[&3].clone());
        let (room, dm) = (room_conv("r"), dm_conv(pc.my_key(), bob.my_key()));
        for (a, b) in [(1, 2), (2, 3), (1, 3)] {
            n.link(a, b);
        }
        let read = |id: PeerId, conv: &str| {
            let e = &n.engines[&id];
            e.tell_read(&e.read_chat(conv));
        };
        bob.send(&room, "to all", None).unwrap();
        bob.send(&dm, "to you", None).unwrap();
        bob.send(&dm, "and this", None).unwrap();
        n.pump();
        let both = |v: &[(&str, u32)]| {
            for e in [&pc, &phone] {
                let mut u = e.unread();
                u.sort();
                assert_eq!(u.iter().map(|(c, n)| (c.as_str(), *n)).collect::<Vec<_>>(), v);
            }
        };
        both(&[(&dm, 2), (&room, 1)]);
        assert!(bob.unread().is_empty(), "his own");
        read(3, &dm);
        n.pump();
        both(&[(&room, 1)]);
        assert!(n.events[&1].lock().unwrap().contains(&Event::Read));
        read(1, &room);
        n.pump();
        both(&[]);
        // Read before it came to the other one.
        n.clock.fetch_add(1, Ordering::SeqCst);
        bob.send(&room, "slow", None).unwrap();
        let held: Vec<_> = { let mut q = n.queue.lock().unwrap(); let at = q.iter().position(|(_, to, _)| *to == 1).unwrap(); q.remove(at).into_iter().collect() };
        n.pump();
        read(3, &room);
        n.pump();
        n.queue.lock().unwrap().extend(held);
        n.pump();
        assert_eq!(n.texts(1, &room), ["to all", "slow"]);
        both(&[]);
    }

    #[test]
    fn what_was_read_while_the_other_was_off_is_not_new_there() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob, phone) = (n.engines[&1].clone(), n.engines[&2].clone(), n.engines[&3].clone());
        let room = room_conv("r");
        n.link(1, 2);
        n.link(2, 3);
        bob.send(&room, "both have it", None).unwrap();
        n.pump();
        n.unlink(1, 2);
        bob.send(&room, "the phone only", None).unwrap();
        n.pump();
        phone.read_chat(&room);
        bob.send(&room, "not read yet", None).unwrap();
        n.pump();
        assert_eq!((pc.unread(), phone.unread()), (vec![(room.clone(), 1)], vec![(room.clone(), 1)]));
        n.link(1, 3);
        assert_eq!(n.texts(1, &room).len(), 3);
        assert_eq!((pc.unread(), phone.unread()), (vec![(room.clone(), 1)], vec![(room.clone(), 1)]), "the last one");
        // Caught up on from Bob, with the phone there to ask.
        n.unlink(1, 3);
        bob.send(&room, "four", None).unwrap();
        n.pump();
        phone.read_chat(&room);
        n.queue.lock().unwrap().clear();
        n.links.insert((1, 3));
        for (a, b) in [(1, 3), (3, 1)] {
            n.engines[&a].link_open(b);
        }
        n.pump();
        assert!(pc.unread().is_empty() && phone.unread().is_empty());
        // One that comes late is not read, whatever was read after it was written.
        n.unlink(2, 3);
        bob.share_page_files(&room, "late", None, vec![], true).unwrap();
        n.clock.fetch_add(60_000, Ordering::SeqCst);
        phone.read_chat(&room);
        n.link(2, 3);
        assert_eq!(phone.unread(), [(room, 1)]);
    }

    #[test]
    fn nobody_else_takes_back_or_reads_for_us() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob) = (n.engines[&1].clone(), n.engines[&2].clone());
        let room = room_conv("r");
        let m = pc.share_page_files(&room, "ours", None, vec![], true).unwrap();
        n.link(1, 2);
        let his = bob.send(&room, "his", None).unwrap();
        n.pump();
        let from = n.log.lock().unwrap().len();
        for f in [Frame::Cancel { ids: vec![m.id.clone(), his.id.clone()] }, Frame::Read { ids: vec![his.id.clone()] }, Frame::Unread { ids: vec![m.id.clone()] }, Frame::Kept { id: m.id.clone(), by: vec!["f".repeat(64)], told: true }] {
            bob.send_frame(1, &frame(&f));
        }
        n.pump();
        assert_eq!(n.log.lock().unwrap().len(), from + 4, "nothing is answered");
        assert_eq!((n.texts(1, &room).len(), pc.unread(), pc.delivered(&m.id)), (2, vec![(room, 1)], 1));
    }

    #[test]
    fn made_up_ids_are_asked_of_our_other_device_once() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob) = (n.engines[&1].clone(), n.engines[&2].clone());
        n.link(1, 2);
        n.link(1, 3);
        let from = n.log.lock().unwrap().len();
        let ids = vec!["a".repeat(32), "b".repeat(32)];
        let day = n.clock.load(Ordering::SeqCst).div_euclid(DAY_MS);
        for _ in 0..5 {
            bob.send_frame(1, &frame(&Frame::Ids { conv: room_conv("r"), day, ids: ids.clone() }));
            n.pump();
        }
        let asked = |n: &Net| n.log.lock().unwrap()[from..].iter().filter(|l| format!("{l:?}").contains("unread")).count();
        assert_eq!(asked(&n), 1);
        // At the bound of what is asked of him: not at all.
        pc.inner.lock().unwrap().peers.get_mut(&2).unwrap().asked.extend((0..MAX_ASKED).map(|i| format!("{i:032}")));
        bob.send_frame(1, &frame(&Frame::Ids { conv: room_conv("r"), day, ids: vec!["c".repeat(32)] }));
        n.pump();
        assert_eq!(asked(&n), 1);
    }

    #[test]
    fn what_an_older_version_counted_stays_unread() {
        let mut s = SqliteStore::memory().unwrap();
        let (me, bob) = (Identity::generate(), Identity::generate());
        for (i, who) in [&bob, &bob, &me, &bob].into_iter().enumerate() {
            s.add(&who.write("room:r", "x", i as i64, &i.to_string(), None, vec![])).unwrap();
        }
        assert_eq!(s.unread().unwrap(), [], "kept before: read");
        s.unread_last("room:r", &me.public(), 2).unwrap();
        let ids = s.unread_ids(Some("room:r")).unwrap();
        assert_eq!(s.get(&ids).unwrap().iter().map(|m| m.ts).collect::<HashSet<_>>(), HashSet::from([1, 3]));
        s.prune(2).unwrap();
        assert_eq!(s.unread().unwrap(), [("room:r".to_string(), 1)]);
    }

    /// Ann (1) with a PC and a phone (3) that have one profile, and Bob (2), in one room.
    fn ann_twice(me: Identity) -> Net {
        let mut n = Net::new();
        n.add(1, "Ann", "r", SqliteStore::memory().unwrap(), me.clone());
        n.add(2, "Bob", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.add(3, "Ann", "r", SqliteStore::memory().unwrap(), me);
        n
    }

    /// Sent within one millisecond, they stand as they were sent, at both ends. (Of one time, the
    /// random ids set the order.)
    #[test]
    fn messages_of_one_moment_keep_their_order() {
        let mut n = people(&[(1, "A"), (2, "B")]);
        n.link(1, 2);
        let said: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        for text in &said {
            n.engines[&1].send(&room_conv("r"), text, None).unwrap();
        }
        n.pump();
        assert_eq!(n.texts(1, &room_conv("r")), said);
        assert_eq!(n.texts(2, &room_conv("r")), said);
        // The clock set back by an hour: the time is as it says.
        n.clock.fetch_sub(3_600_000, Ordering::SeqCst);
        assert_eq!(n.engines[&1].send(&room_conv("r"), "back", None).unwrap().ts, n.clock.load(Ordering::SeqCst));
    }

    /// A picture of a stream goes only between members let in, only when asked for, one for each
    /// ask, and not to one who asks without a pause.
    #[test]
    fn a_streams_picture_is_asked_for_and_comes_once() {
        let mut n = people(&[(1, "A"), (2, "B")]);
        assert!(!n.engines[&1].ask_still(2), "no link");
        n.link(1, 2);
        let got = |id: PeerId| std::mem::take(&mut *n.events[&id].lock().unwrap()).into_iter().filter(|e| matches!(e, Event::StillAsked { .. } | Event::Still { .. })).collect::<Vec<_>>();
        // The biggest one there may be, and the sealed link carries it.
        let jpeg = "x".repeat(MAX_STILL);
        assert!(frame(&Frame::Stilled { ms: u64::MAX, jpeg: jpeg.clone() }).len() <= MAX_FRAME);
        n.engines[&2].send_still(1, 5, &jpeg);
        n.pump();
        assert_eq!(got(1), [], "not asked for");
        assert!(n.engines[&1].ask_still(2) && n.engines[&1].ask_still(2));
        n.pump();
        assert_eq!(got(2), [Event::StillAsked { peer: 1 }], "the second at once is not looked at");
        n.engines[&2].send_still(1, 5, &jpeg);
        n.engines[&2].send_still(1, 6, &jpeg);
        n.pump();
        assert_eq!(got(1), [Event::Still { peer: 2, ms: 5, jpeg: jpeg.clone() }]);
        n.clock.fetch_add(STILL_EVERY_MS, Ordering::SeqCst);
        n.engines[&1].ask_still(2);
        n.pump();
        assert_eq!(got(2).len(), 1);
        n.engines[&2].send_still(1, 5, &"x".repeat(MAX_STILL + 1));
        n.pump();
        assert_eq!(got(1), [], "too big");
    }

    /// One who waits to be let in gets no picture of a stream, and no word that one was asked for.
    #[test]
    fn a_streams_picture_waits_for_trust() {
        let mut n = people(&[(1, "A"), (2, "B")]);
        n.engines[&2].admit_by_app();
        n.link(1, 2);
        n.engines[&1].ask_still(2);
        n.pump();
        n.engines[&2].send_still(1, 5, "x");
        n.pump();
        assert!([1, 2].iter().all(|id| !n.events[id].lock().unwrap().iter().any(|e| matches!(e, Event::StillAsked { .. } | Event::Still { .. }))));
    }

    /// What a hidden member gets is not counted until they are seen, neither at once nor caught up
    /// on; what was counted before stays.
    #[test]
    fn delivered_does_not_tell_of_a_hidden_member() {
        let mut n = Net::new();
        for (id, name) in [(1, "Ann"), (2, "Bob"), (3, "Cid")] {
            n.add(id, name, "r", SqliteStore::memory().unwrap(), Identity::generate());
        }
        let (ann, bob) = (n.engines[&1].clone(), n.engines[&2].clone());
        let (room, dm) = (room_conv("r"), dm_conv(ann.my_key(), bob.my_key()));
        n.link(1, 2);
        let before = ann.send(&room, "before", None).unwrap();
        n.pump();
        assert!(ann.set_hidden(HashSet::from([2]), &HashSet::from([2, 3])), "drawn again");
        assert!(!ann.set_hidden(HashSet::from([2]), &HashSet::from([2, 3])), "each second, for nothing");
        assert!(ann.is_hidden(bob.my_key()));
        let said = [ann.send(&room, "in the room", None).unwrap(), ann.send(&dm, "to him", None).unwrap()];
        n.pump();
        assert_eq!((n.texts(2, &room).len(), n.texts(2, &dm).len()), (2, 1), "he has them");
        let count = |m: &Message| ann.delivered(&m.id);
        assert_eq!((count(&before), said.each_ref().map(count)), (1, [0, 0]));
        assert!(!ann.can_cancel(&said[0].id), "and it is not taken back from him");
        // Away while something is written to another, back hidden: it comes with the day.
        ann.link_closed(2);
        bob.link_closed(1);
        n.link(1, 3);
        let missed = ann.send(&room, "missed", None).unwrap();
        n.pump();
        n.link(1, 2);
        n.pump();
        ann.set_hidden(HashSet::from([2]), &HashSet::from([2, 3]));
        assert_eq!((n.texts(2, &room).len(), count(&missed)), (3, 1), "by the other one");
        // He goes: off the room's list before his link closes.
        ann.set_hidden(HashSet::new(), &HashSet::from([3]));
        assert!(ann.is_hidden(bob.my_key()));
        assert_eq!((count(&before), said.each_ref().map(count)), (2, [1, 0]), "his leaving tells nothing");
        // Seen in the room again.
        ann.set_hidden(HashSet::new(), &HashSet::from([2, 3]));
        assert_eq!((count(&before), said.each_ref().map(count), count(&missed)), (2, [2, 1], 2), "the third one had them too");
        assert!(n.events[&1].lock().unwrap().iter().any(|e| *e == Event::Delivered { id: said[0].id.clone(), count: 2 }), "drawn again");
    }

    #[test]
    fn our_own_hidden_device_takes_nothing_off_the_count() {
        let mut n = ann_twice(Identity::generate());
        for (a, b) in [(1, 2), (1, 3), (2, 3)] {
            n.link(a, b);
        }
        // Both devices of hers are hidden, as she wants it; Bob is not.
        let pc = n.engines[&1].clone();
        pc.set_hidden(HashSet::from([3]), &HashSet::from([2, 3]));
        let said = pc.send(&room_conv("r"), "hi", None).unwrap();
        n.pump();
        assert!(pc.on_our_device(&said.id));
        assert_eq!(pc.delivered(&said.id), 1);
    }

    #[test]
    fn what_is_written_to_who_may_not_know_of_us_waits() {
        let mut n = Net::new();
        for (id, name) in [(1, "Ann"), (2, "Bob")] {
            n.add(id, name, "r", SqliteStore::memory().unwrap(), Identity::generate());
        }
        let (ann, bob) = (n.engines[&1].clone(), n.engines[&2].clone());
        let (room, dm) = (room_conv("r"), dm_conv(ann.my_key(), bob.my_key()));
        ann.set_waiting(HashSet::from([room.clone()]));
        ann.send(&room, "later", None).unwrap();
        assert_eq!(ann.send(&dm, "to him", None), Err(SendError::NobodyOnline), "only where someone waits");
        n.link(1, 2);
        n.pump();
        assert_eq!(n.texts(2, &room), ["later"]);
    }

    #[test]
    fn a_direct_step_goes_to_every_device_of_theirs() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob) = (n.engines[&1].clone(), n.engines[&2].clone());
        n.link(1, 2);
        n.link(2, 3);
        assert!(bob.send_direct(pc.my_key(), "invite", "1", "x"));
        n.pump();
        let heard = |id: PeerId| n.events[&id].lock().unwrap().iter().filter(|e| matches!(e, Event::Direct { .. })).count();
        assert_eq!((heard(1), heard(3), heard(2)), (1, 1, 0));
    }

    #[test]
    fn our_devices_hear_where_we_are_hidden() {
        let mut n = ann_twice(Identity::generate());
        let (pc, bob, phone) = (n.engines[&1].clone(), n.engines[&2].clone(), n.engines[&3].clone());
        let rooms = |on, at| vec![HiddenRoom { room: "r".into(), on, at }];
        let heard = |n: &Net, id: PeerId| n.events[&id].lock().unwrap().iter().filter_map(|e| if let Event::Hidden { rooms } = e { Some(rooms.clone()) } else { None }).collect::<Vec<_>>();
        pc.set_hidden_rooms(&rooms(true, 5));
        for (a, b) in [(1, 2), (1, 3), (2, 3)] {
            n.link(a, b);
        }
        assert_eq!(heard(&n, 3), [rooms(true, 5)], "one that comes");
        phone.set_hidden_rooms(&rooms(false, 7));
        phone.set_hidden_rooms(&rooms(false, 7));
        n.pump();
        assert_eq!(heard(&n, 1), [rooms(false, 7)], "a change, once");
        assert!(heard(&n, 2).is_empty(), "nobody else's matter");
        pc.on_frame(2, &frame(&Frame::Hidden { rooms: rooms(true, 9) }));
        bob.set_hidden_rooms(&rooms(true, 9));
        n.pump();
        assert_eq!(heard(&n, 1).len(), 1, "nor anybody else's to say");
    }

    fn two_devices(me: Identity) {
        let mut n = ann_twice(me);
        let (pc, bob, phone) = (n.engines[&1].clone(), n.engines[&2].clone(), n.engines[&3].clone());
        let dm = dm_conv(pc.my_key(), bob.my_key());
        n.link(1, 2);
        pc.send(&room_conv("r"), "room", None).unwrap();
        bob.send(&dm, "private", None).unwrap();
        n.pump();
        n.engines[&1].write(|s| s.add(&Identity::generate().write(&room_conv("other"), "Eve", n.clock.load(Ordering::SeqCst), "elsewhere", None, vec![]))).unwrap();
        pc.set_busy(Some(5), true);
        n.link(1, 3);
        assert_eq!((pc.devices(), phone.devices()), (vec![3], vec![1]));
        assert!(phone.peers().is_empty(), "no one to write to");
        assert_eq!(phone.send(&room_conv("r"), "alone", None), Err(SendError::NobodyOnline));
        for (conv, text) in [(room_conv("r"), "room"), (dm.clone(), "private"), (room_conv("other"), "elsewhere")] {
            assert_eq!(n.texts(3, &conv), [text]);
        }
        let busy = |n: &Net, id: PeerId| n.events[&id].lock().unwrap().iter().filter(|e| matches!(e, Event::Busy { .. })).cloned().collect::<Vec<_>>();
        assert_eq!(busy(&n, 3), [Event::Busy { peer: 1, since: Some(5), now: false }]);
        phone.set_busy(Some(9), true);
        n.pump();
        assert_eq!(busy(&n, 1), [Event::Busy { peer: 3, since: Some(9), now: true }]);
        pc.set_busy(Some(6), false);
        n.pump();
        assert_eq!(busy(&n, 3)[1..], [Event::Busy { peer: 1, since: Some(6), now: false }], "came back by itself");
        // Written on the phone: Bob has it, the PC too, and it counts as with one other.
        n.link(2, 3);
        let m = phone.send(&dm, "from the phone", None).unwrap();
        n.pump();
        assert!(n.texts(1, &dm).contains(&"from the phone".into()));
        assert_eq!(phone.delivered(&m.id), 1);
        // Come to one device only: the other one has it once told.
        n.unlink(2, 3);
        bob.send(&dm, "to the pc", None).unwrap();
        n.pump();
        assert!(!n.texts(3, &dm).contains(&"to the pc".into()));
        pc.tell_devices(&dm);
        n.pump();
        assert!(n.texts(3, &dm).contains(&"to the pc".into()));
        // Written on the phone with only the PC there: Bob has it from the PC, and both know.
        let later = phone.share_page_files(&room_conv("r"), "by way of the pc", None, vec![], true).unwrap();
        n.pump();
        assert_eq!((phone.delivered(&later.id), phone.on_our_device(&later.id)), (0, true));
        assert!(!n.texts(2, &room_conv("r")).contains(&"by way of the pc".into()));
        pc.pass_on(&room_conv("r"));
        n.pump();
        assert!(n.texts(2, &room_conv("r")).contains(&"by way of the pc".into()));
        // And with nobody at all: it waits for whoever comes.
        n.unlink(1, 3);
        let alone = phone.share_page_files(&room_conv("r"), "to nobody", None, vec![], true).unwrap();
        assert_eq!((phone.delivered(&alone.id), phone.on_our_device(&alone.id)), (0, false));
        n.link(2, 3);
        assert!(n.texts(2, &room_conv("r")).contains(&"to nobody".into()));
        assert_eq!(phone.delivered(&alone.id), 1);
        n.clock.fetch_add(RESYNC_MS, Ordering::SeqCst);
        bob.tick();
        n.pump();
        assert_eq!(phone.delivered(&later.id), 1, "he had it from the pc");
        assert_eq!(phone.authors().into_iter().map(|(_, name)| name).collect::<HashSet<_>>(), HashSet::from(["Ann".into(), "Bob".into(), "Eve".into()]));
        // Bob is told nothing of what the devices tell each other.
        assert!(busy(&n, 2).is_empty());
        assert!(n.texts(2, &room_conv("other")).is_empty());
    }

    #[test]
    fn a_second_device_is_known_before_any_link() {
        let secret = |n: u8| Identity::from_secret_hex(&crate::hex(&[n; 32])).unwrap();
        let (ann, bob) = (secret(1).public(), secret(2).public());
        let dir = crate::test_folder::Folder::new("signed");
        let path = dir.join("chat.db");
        let mut n = Net::new();
        n.add(1, "Ann", "r", SqliteStore::memory().unwrap(), secret(1));
        n.add(2, "Bob", "r", SqliteStore::open(&path).unwrap(), secret(2));
        // Ann's phone, with no link to Bob.
        n.add(3, "Ann", "r", SqliteStore::memory().unwrap(), secret(1));
        n.add(4, "Ann", "other", SqliteStore::memory().unwrap(), secret(1));
        let sig = n.engines[&3].sign_member(3, 2);
        assert_eq!(n.engines[&2].signed_member(3, 2, "Ann", &sig), None, "a key not known yet");
        n.link(1, 2);
        assert_eq!(n.engines[&2].signed_member(3, 2, "Ann", &sig), Some(ann.clone()));
        assert_eq!(n.engines[&2].signed_member(3, 2, "Ann on a phone", &sig), Some(ann.clone()), "let in now, whatever the name");
        // Bob starts anew: the key is kept with its name, nobody is linked.
        n.add(2, "Bob", "r", SqliteStore::open(&path).unwrap(), secret(2));
        let e = &n.engines[&2];
        assert_eq!(e.signed_member(3, 2, "ann", &sig), Some(ann));
        assert_eq!(e.signed_member(3, 2, "Zed", &sig), None, "no key known for that name");
        assert_eq!(e.signed_member(3, 2, "", &sig), None);
        // For another member, reader or room, of another key, or damaged: nobody's.
        assert_eq!(e.signed_member(5, 2, "Ann", &sig), None);
        assert_eq!(e.signed_member(3, 5, "Ann", &sig), None);
        assert_eq!(e.signed_member(3, 2, "Ann", &n.engines[&4].sign_member(3, 2)), None);
        assert_eq!(e.signed_member(3, 2, "Ann", &secret(9).sign(b"x")), None);
        assert_eq!(e.signed_member(3, 2, "Ann", "?"), None);
        assert_eq!(e.signed_member(3, 2, "anyone", &e.sign_member(3, 2)), Some(bob), "our own device");
        // It lets nobody in.
        assert!(e.proven().is_empty() && e.peers().is_empty());
    }

    #[test]
    fn two_devices_of_one_person_have_the_same_chats() {
        two_devices(Identity::generate());
        #[cfg(pq)]
        two_devices(pq_id());
    }

    /// Someone with no key of ours sends our own frames back to us, or has only one of our keys.
    #[test]
    fn our_own_hello_sent_back_is_no_device() {
        let sent: Arc<Mutex<Vec<String>>> = Arc::default();
        let out = sent.clone();
        let e = Engine::new(Identity::generate(), "A", room_conv("r"), Box::new(SqliteStore::memory().unwrap()), move |_, t| out.lock().unwrap().push(t.to_string()), |_| {});
        e.set_binding(|_| Some("same".into()));
        e.link_open(2);
        for _ in 0..4 {
            let back = std::mem::take(&mut *sent.lock().unwrap());
            for f in back {
                e.on_frame(2, &f);
            }
        }
        assert!(e.devices().is_empty() && e.peers().is_empty());
        #[cfg(pq)]
        {
            let me = pq_id();
            let mut n = ann_twice(me.clone());
            let mut half = me;
            half = half.without_pq();
            n.add(4, "Ann", "r", SqliteStore::memory().unwrap(), half);
            n.link(1, 4);
            assert!(n.engines[&1].devices().is_empty(), "without the second key");
        }
    }

    fn ids() -> (Identity, Identity, Identity) {
        (Identity::generate(), Identity::generate(), Identity::generate())
    }

    /// An identity with its ML-DSA key (as one made by the app on Windows).
    #[cfg(pq)]
    fn pq_id() -> Identity {
        Identity::load_or_create(&crate::test_folder::Folder::new("pq").join("chat.key")).unwrap()
    }

    /// Two members with the layer: after the handshake the link is sealed both ways and what goes
    /// on the wire shows no text; a member without it (macOS) still talks, unsealed.
    #[cfg(pq)]
    #[test]
    fn pq_link_sealed_and_members_without_it_still_talk() {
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
        // A second hello on the live link (never sent by an app) changes nothing: the link stays
        // sealed and talks (before, its keys were dropped under frames still sealed).
        let kb = n.engines[&2].my_key().to_string();
        n.engines[&1].on_frame(2, &serde_json::json!({ "k": "hello", "key": kb, "name": "B", "nonce": "again", "v": 2 }).to_string());
        n.pump();
        assert!(n.engines[&1].seal.sealed(2), "still sealed after a hello again");
        n.engines[&2].send(&room, "still here", None).unwrap();
        n.pump();
        assert!(n.texts(1, &room).contains(&"still here".to_string()));
    }

    /// A member's ML-DSA key made anew (the file lost), the Ed25519 key the same: the new one
    /// is kept in place of the old (the user's call 2026-12-10), the link is sealed on both sides
    /// and talks both ways, and the UI is told (`Event::KeyChanged`). Before (round 1 of the 0.5
    /// review) one side sealed and the other did not: nothing went through.
    #[cfg(pq)]
    #[test]
    fn pq_key_changed_kept_and_both_talk() {
        let dir = crate::test_folder::Folder::new("pin");
        let kp = dir.join("chat.key");
        let b = Identity::load_or_create(&kp).unwrap();
        let mut n = Net::new();
        let store_a = dir.join("a.db");
        n.add(1, "A", "r", SqliteStore::open(&store_a).unwrap(), pq_id());
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.link(1, 2);
        assert!(n.engines[&1].seal.sealed(2), "sealed the first time");
        n.unlink(1, 2);
        std::fs::remove_file(crate::model::pq_path(&kp)).unwrap();
        let b2 = Identity::load_or_create(&kp).unwrap();
        let q = n.queue.clone();
        let c = n.clock.clone();
        let b2e = Engine::with_clock(b2, "B", room_conv("r"), Box::new(SqliteStore::memory().unwrap()), move |to, f| q.lock().unwrap().push_back((2, to, f.to_string())), |_| {}, move || c.load(Ordering::SeqCst));
        b2e.set_binding(|peer| Some(format!("{}-{}", peer.min(2), peer.max(2))));
        n.engines.insert(2, Arc::new(b2e));
        n.link(1, 2);
        assert_eq!(n.engines[&1].peers().len(), 1, "proven");
        assert!(n.engines[&1].seal.sealed(2) && n.engines[&2].seal.sealed(1), "sealed on both sides");
        assert!(n.events[&1].lock().unwrap().iter().any(|e| matches!(e, Event::KeyChanged { .. })), "the UI is told");
        let room = room_conv("r");
        n.engines[&1].send(&room, "from A", None).unwrap();
        n.engines[&2].send(&room, "from B", None).unwrap();
        n.pump();
        assert!(n.texts(2, &room).contains(&"from A".to_string()) && n.texts(1, &room).contains(&"from B".to_string()), "both ways");
    }

    /// A member M linked to A and to V passes V's proof on to A (round 1 of the 0.5 review: the
    /// proof of 0.4 named only its signer, so A took M for V and gave it A's private chat with V).
    /// The proof names both sides: not taken, nor is a hello cut down to 0.4's by M.
    #[test]
    fn relayed_proof_not_taken() {
        let mut n = Net::new();
        let (a, v, m) = ids();
        let mk = m.public();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "V", "r", SqliteStore::memory().unwrap(), v);
        // A sees V once on a real link.
        n.link(1, 2);
        assert_eq!(n.engines[&1].peers().len(), 1);
        n.unlink(1, 2);
        let take = |n: &Net, from: PeerId, to: PeerId| -> Vec<String> {
            let mut q = n.queue.lock().unwrap();
            let (hit, rest): (Vec<_>, Vec<_>) = q.drain(..).partition(|(f, t, _)| *f == from && *t == to);
            q.extend(rest);
            hit.into_iter().map(|(_, _, s)| s).collect()
        };
        for cut in [false, true] {
            // M is peer 9 to both.
            n.engines[&1].link_closed(9);
            n.engines[&2].link_closed(9);
            n.queue.lock().unwrap().clear();
            n.engines[&1].link_open(9);
            n.engines[&2].link_open(9);
            let hello_a: serde_json::Value = serde_json::from_str(&take(&n, 1, 9)[0]).unwrap();
            let mut hello_v: serde_json::Value = serde_json::from_str(&take(&n, 2, 9)[0]).unwrap();
            // To V: M as itself, with A's nonce (and, cut down, as an old version).
            let mut to_v = serde_json::json!({ "k": "hello", "key": mk, "name": "M", "nonce": hello_a["nonce"], "v": 2 });
            if cut {
                to_v["v"] = 0.into();
                hello_v["v"] = 0.into();
                hello_v.as_object_mut().unwrap().remove("pq");
            }
            n.engines[&2].on_frame(9, &to_v.to_string());
            let proof_v = take(&n, 2, 9);
            // To A: V's hello, then V's proof.
            n.engines[&1].on_frame(9, &hello_v.to_string());
            for f in proof_v {
                n.engines[&1].on_frame(9, &f);
            }
            assert!(n.engines[&1].peers().is_empty(), "M taken for V (cut down: {cut})");
        }
        // Both ways (round 2 of the review): M names A's key to V and V's to A, passing each
        // one's hello and proof on whole. Each proof names its own link (both DTLS
        // fingerprints): the one V made for M's link to V does not hold on M's link to A.
        n.engines[&1].link_closed(9);
        n.engines[&2].link_closed(9);
        n.queue.lock().unwrap().clear();
        n.engines[&1].link_open(9);
        n.engines[&2].link_open(9);
        let hello_a = take(&n, 1, 9).remove(0);
        let hello_v = take(&n, 2, 9).remove(0);
        n.engines[&2].on_frame(9, &hello_a);
        n.engines[&1].on_frame(9, &hello_v);
        let (proof_v, proof_a) = (take(&n, 2, 9), take(&n, 1, 9));
        for f in proof_v {
            n.engines[&1].on_frame(9, &f);
        }
        for f in proof_a {
            n.engines[&2].on_frame(9, &f);
        }
        assert!(n.engines[&1].peers().is_empty() && n.engines[&2].peers().is_empty(), "M taken for V and for A, passing both ways");
    }

    /// The first key that proves itself as a name in a room is kept for it: the same name with
    /// another key later (someone else, or a server in between handing out its own) is not trusted
    /// (`Event::Peer { trusted: false }`: its media waits for the user), the first one again is.
    /// Round 6 of the 0.5 review.
    #[test]
    fn a_name_keeps_its_key() {
        let mut n = Net::new();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), Identity::generate());
        let id1 = Identity::generate();
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), id1.clone());
        n.link(1, 2);
        let trusted = |n: &Net| n.events[&1].lock().unwrap().iter().rev().find_map(|e| if let Event::Peer { trusted, .. } = e { Some(*trusted) } else { None });
        assert_eq!(trusted(&n), Some(true), "first seen");
        n.unlink(1, 2);
        n.events[&1].lock().unwrap().clear();
        let q = n.queue.clone();
        let c = n.clock.clone();
        let other = Engine::with_clock(Identity::generate(), "B", room_conv("r"), Box::new(SqliteStore::memory().unwrap()), move |to, f| q.lock().unwrap().push_back((2, to, f.to_string())), |_| {}, move || c.load(Ordering::SeqCst));
        other.set_binding(|peer| Some(format!("{}-{}", peer.min(2), peer.max(2))));
        let first = n.engines.insert(2, Arc::new(other)).unwrap();
        n.link(1, 2);
        assert_eq!(trusted(&n), Some(false), "the same name with another key");
        n.unlink(1, 2);
        n.events[&1].lock().unwrap().clear();
        n.engines.insert(2, first);
        n.link(1, 2);
        assert_eq!(trusted(&n), Some(true), "the first key again");
        // Names that read as "B": another key under them is held too (round 7 of the review);
        // an empty one is never trusted.
        let as_name = |n: &mut Net, name: &str, id: &Identity| {
            n.unlink(1, 2);
            n.events[&1].lock().unwrap().clear();
            let q = n.queue.clone();
            let c = n.clock.clone();
            let e = Engine::with_clock(id.clone(), name, room_conv("r"), Box::new(SqliteStore::memory().unwrap()), move |to, f| q.lock().unwrap().push_back((2, to, f.to_string())), |_| {}, move || c.load(Ordering::SeqCst));
            e.set_binding(|peer| Some(format!("{}-{}", peer.min(2), peer.max(2))));
            n.engines.insert(2, Arc::new(e));
            n.link(1, 2);
            trusted(n)
        };
        let id2 = Identity::generate();
        for name in ["B\u{200B}", "b", " B  ", "\u{0412}", "B\u{202E}", "B\u{E0100}", "\u{FF22}", "\u{1D401}"] {
            assert_eq!(as_name(&mut n, name, &id2), Some(false), "another key as {name:?}");
        }
        assert_eq!(as_name(&mut n, "\u{200B} ", &Identity::generate()), Some(false), "an empty name");
        // Trusted by the user: both keys go from then on (two PCs of one person).
        n.engines[&1].trust("B", &id2.public());
        assert_eq!(as_name(&mut n, "B", &id2), Some(true), "the trusted key");
        assert_eq!(as_name(&mut n, "B", &id1), Some(true), "the first key still");
    }

    /// One whose key is not the one known for its name gets nothing of the chats, old or new, and
    /// nothing of theirs is taken, until the user lets them in; then both catch up.
    #[test]
    fn a_held_member_gets_nothing_until_let_in() {
        let room = room_conv("r");
        let mut n = Net::new();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.link(1, 2);
        n.engines[&1].send(&room, "old", None).unwrap();
        n.pump();
        n.add(3, "B", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.link(1, 3);
        let key = n.engines[&3].my_key().to_string();
        // What they said of themselves meanwhile: the last word counts.
        for here in (0..=MAX_EARLY).map(|i| i % 2 == 1).chain([false]) {
            n.engines[&3].set_here(!here);
            n.engines[&3].set_here(here);
        }
        n.engines[&1].send(&room, "new", None).unwrap();
        n.engines[&3].send(&room, "from the other B", None).unwrap();
        n.pump();
        assert_eq!(n.texts(3, &room), ["from the other B"], "nothing of ours");
        assert!(!n.texts(1, &room).contains(&"from the other B".to_string()), "nothing of theirs");
        assert_eq!(n.engines[&1].peers().len(), 1);
        assert!(!n.engines[&1].send_direct(&key, "invite", "1", "x"));
        // Nor at a resync, nor a file they know of (told to ask later).
        n.clock.fetch_add(RESYNC_MS, Ordering::SeqCst);
        n.engines[&1].tick();
        n.engines[&3].tick();
        n.pump();
        assert_eq!(n.texts(3, &room).len(), 1, "nothing at a resync");
        n.engines[&1].on_frame(3, &frame(&Frame::Fget { file: "0".repeat(32), xfer: 7, offset: 0, rate: 0, owner: None }));
        assert!(matches!(serde_json::from_str(&n.queue.lock().unwrap().pop_front().unwrap().2), Ok(Frame::Ferr { xfer: 7, why }) if why == crate::files::BUSY));
        // Not by another key or name than the ones it proved.
        n.engines[&1].admit(3, &key, "C");
        n.engines[&1].admit(3, n.engines[&2].my_key(), "B");
        assert_eq!(n.engines[&1].peers().len(), 1);
        n.engines[&1].admit(3, &key, "B");
        n.pump();
        assert!(!n.engines[&1].active_keys().contains(&key), "not at that device, by their last word");
        for id in [1, 3] {
            let mut t = n.texts(id, &room);
            t.sort();
            assert_eq!(t, ["from the other B", "new", "old"], "caught up: {id}");
        }
    }

    /// What `id` was last told of who came: (trusted, uninvited).
    fn came(n: &Net, id: PeerId) -> Option<(bool, bool)> {
        n.events[&id].lock().unwrap().iter().rev().find_map(|e| if let Event::Peer { trusted, uninvited, .. } = e { Some((*trusted, *uninvited)) } else { None })
    }

    fn secrets(n: &Net, id: PeerId) -> Vec<String> {
        n.engines[&id].read(|s| s.secrets(n.engines[&id].room())).unwrap()
    }

    /// `n` people in the room "r", each with their own store, none linked.
    fn people(names: &[(PeerId, &str)]) -> Net {
        let mut n = Net::new();
        for (id, name) in names {
            n.add(*id, name, "r", SqliteStore::memory().unwrap(), Identity::generate());
        }
        n
    }

    /// Once the room has a secret, someone new is let in only with it; one without waits for the
    /// user on both sides, and has it from then on.
    #[test]
    fn a_newcomer_without_the_invite_waits() {
        let room = room_conv("r");
        let mut n = people(&[(1, "A"), (2, "B"), (3, "C")]);
        let secret = n.engines[&1].invite_secret().unwrap();
        assert_eq!(n.engines[&1].invite_secret().as_ref(), Some(&secret), "one secret, not one a link");
        n.engines[&2].came_with_secret(&secret.to_lowercase());
        n.link(1, 2);
        assert_eq!((came(&n, 1), came(&n, 2)), (Some((true, false)), Some((true, false))), "by the invite");
        n.link(1, 3);
        assert_eq!(came(&n, 1), Some((false, true)), "without it");
        n.engines[&1].send(&room, "hi", None).unwrap();
        n.pump();
        assert!(n.texts(3, &room).is_empty() && secrets(&n, 3).is_empty(), "nothing goes to one held, the secret least of all");
        assert_eq!(n.texts(2, &room), ["hi"]);
        // Let in: they know the secret now, so the others let them in too.
        n.engines[&1].trust("C", n.engines[&3].my_key());
        n.engines[&1].admit(3, n.engines[&3].my_key(), "C");
        n.pump();
        assert_eq!(secrets(&n, 3), [secret]);
        n.link(2, 3);
        assert_eq!((came(&n, 2), came(&n, 3)), (Some((true, false)), Some((true, false))));
        assert_eq!(n.texts(3, &room), ["hi"]);
        // And come back as anyone known.
        n.unlink(1, 3);
        n.link(1, 3);
        assert_eq!(came(&n, 1), Some((true, false)));
    }

    /// A proof with the secret holds on its own link only: sent on by someone in between, or for
    /// another key, it lets nobody in.
    #[test]
    fn the_secret_is_shown_for_one_link_only() {
        let mut n = people(&[(1, "A"), (2, "B"), (3, "M")]);
        let secret = n.engines[&1].invite_secret().unwrap();
        n.engines[&2].came_with_secret(&secret);
        // B shows M that it knows the secret; M hands the same to A.
        n.link(2, 3);
        let tags = n.log.lock().unwrap().iter().find_map(|f| match serde_json::from_str(f) {
            Ok(Frame::Proof { room, .. }) if !room.is_empty() => Some(room),
            _ => None,
        });
        let tags = tags.expect("B's proof has a tag");
        n.links.insert((1, 3));
        n.engines[&1].link_open(3);
        n.engines[&3].link_open(1);
        loop {
            let Some((from, to, mut f)) = n.queue.lock().unwrap().pop_front() else { break };
            if let (3, Ok(Frame::Proof { sig, v, pq, .. })) = (from, serde_json::from_str(&f)) {
                f = frame(&Frame::Proof { sig, v, pq, room: tags.clone() });
            }
            n.engines[&to].on_frame(from, &f);
        }
        assert_eq!(came(&n, 1), Some((false, true)));
        assert!(n.log.lock().unwrap().iter().all(|f| !f.contains(&secret)), "the secret itself goes to nobody who is not in");
    }

    /// Members known from before the room had a secret stay known, also under a new name; so is one
    /// whose code the user compared. A known name with another key waits even with the secret.
    #[test]
    fn who_was_known_stays_known() {
        let mut n = people(&[(1, "A"), (2, "B")]);
        n.link(1, 2);
        assert_eq!(came(&n, 1), Some((true, false)), "no secret yet: taken as before");
        let secret = n.engines[&1].invite_secret().unwrap();
        n.pump();
        assert_eq!(secrets(&n, 2), [secret.clone()], "a new secret goes to who is here");
        let me = n.engines[&2].me.clone();
        let again = |n: &mut Net, name: &str, me: &Identity, secret: Option<&str>| {
            n.unlink(1, 2);
            n.events[&1].lock().unwrap().clear();
            n.add(2, name, "r", SqliteStore::memory().unwrap(), me.clone());
            if let Some(s) = secret {
                n.engines[&2].came_with_secret(s);
            }
            n.link(1, 2);
            came(n, 1)
        };
        assert_eq!(again(&mut n, "B", &me, None), Some((true, false)), "known");
        assert_eq!(again(&mut n, "Bo", &me, None), Some((true, false)), "the same key, renamed");
        let other = Identity::generate();
        assert_eq!(again(&mut n, "B", &other, Some(&secret)), Some((false, false)), "a known name, another key");
        assert_eq!(again(&mut n, "D", &other, None), Some((false, true)));
        n.engines[&1].set_verified(&other.public(), true);
        assert_eq!(n.engines[&1].verified(), [other.public()]);
        assert_eq!(again(&mut n, "D", &other, None), Some((true, false)), "compared");
        n.engines[&1].set_verified(&other.public(), false);
        assert!(n.engines[&1].verified().is_empty());
    }

    /// Two members who each made a secret before they met keep their own, also when someone with the
    /// other one is let in by the user; one person's devices come to have both.
    #[test]
    fn secrets_made_apart_stay_apart_but_for_our_own_devices() {
        let mut n = people(&[(1, "A"), (2, "B"), (3, "D")]);
        n.link(1, 2);
        n.unlink(1, 2);
        let (a, b) = (n.engines[&1].invite_secret().unwrap(), n.engines[&2].invite_secret().unwrap());
        n.link(1, 2);
        assert_eq!((secrets(&n, 1), secrets(&n, 2)), (vec![a.clone()], vec![b.clone()]));
        n.engines[&3].came_with_secret(&b);
        n.link(1, 3);
        assert_eq!((came(&n, 1), came(&n, 3)), (Some((false, true)), Some((false, true))));
        trust_each_other(&n, 1, 3);
        assert_eq!((secrets(&n, 1), secrets(&n, 3)), (vec![a.clone()], vec![b.clone()]));
        // A link never adds to a room's.
        n.engines[&1].came_with_secret(&b);
        assert_eq!(secrets(&n, 1), [a.clone()]);
        // A's phone has made one too; A's guest then knows the phone's as well.
        n.add(5, "A", "r", SqliteStore::memory().unwrap(), n.engines[&1].me.clone());
        let c = n.engines[&5].invite_secret().unwrap();
        n.add(4, "G", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.engines[&4].came_with_secret(&a);
        n.link(1, 4);
        n.link(1, 5);
        assert_eq!(secrets(&n, 1), [a.clone(), c.clone()], "one's own stays the first, for invites");
        assert_eq!(secrets(&n, 5), [c.clone(), a.clone()]);
        assert_eq!(secrets(&n, 4), [a, c]);
    }

    /// The users of `a` and `b` both press "Trust".
    fn trust_each_other(n: &Net, a: PeerId, b: PeerId) {
        for (x, y) in [(a, b), (b, a)] {
            let (key, name) = (n.engines[&y].my_key().to_string(), n.engines[&y].my_name());
            n.engines[&x].trust(&name, &key);
            n.engines[&x].admit(y, &key, &name);
        }
        n.pump();
    }

    /// Someone let in where the room had no secret yet can neither bring one of their own to those
    /// who have it, nor get theirs through who let them in: not even once these two trust each
    /// other, and not by an invite made in between.
    #[test]
    fn a_secret_goes_no_further_than_the_word_for_who_has_it() {
        // C, there since before A made the secret or come by the code, takes M as rooms always did.
        for (told, known) in [(true, true), (true, false), (false, true), (false, false)] {
            let case = format!("M told one: {told}, C known: {known}");
            let mut n = people(&[(1, "A"), (2, "C"), (3, "M"), (4, "G")]);
            if known {
                n.link(1, 2);
                n.unlink(1, 2);
            }
            let secret = n.engines[&1].invite_secret().unwrap();
            n.link(2, 3);
            assert_eq!(came(&n, 2), Some((true, false)));
            let fake = |i: usize| i.to_string().repeat(crate::secret::SECRET_LEN);
            if told {
                n.engines[&2].on_frame(3, &frame(&Frame::Secrets { secrets: (0..8).map(fake).collect() }));
                assert_eq!(secrets(&n, 2), [fake(0)]);
                n.engines[&3].came_with_secret(&fake(0));
                // C's guest, by an invite with it.
                n.engines[&4].came_with_secret(&n.engines[&2].invite_secret().unwrap());
                n.link(2, 4);
            }
            n.link(1, 2);
            assert_eq!(came(&n, 1), Some((known, !known)), "{case}");
            trust_each_other(&n, 1, 2);
            if told {
                n.link(1, 4);
                trust_each_other(&n, 1, 4);
            }
            n.pump();
            assert_eq!(secrets(&n, 1), [secret.clone()], "{case}");
            assert!(!secrets(&n, 3).contains(&secret), "{case}: C does not know who M is");
            n.link(1, 3);
            assert_eq!(came(&n, 1), Some((false, true)), "{case}");
            // The whole link is good for C, whatever M said.
            n.engines[&2].came_with_secret(&secret);
            n.pump();
            assert_eq!(secrets(&n, 2), [secret.clone()], "{case}");
            n.link(2, 3);
            assert!(!secrets(&n, 3).contains(&secret), "{case}");
        }
    }

    /// What we only heard of is told to nobody, not even to who the user trusts.
    #[test]
    fn a_secret_only_heard_of_is_not_told_on() {
        let mut n = people(&[(1, "A"), (2, "C")]);
        n.link(1, 2);
        let heard = crate::secret::new_secret();
        n.engines[&2].on_frame(1, &frame(&Frame::Secrets { secrets: vec![heard.clone()] }));
        assert_eq!(n.engines[&2].invite_secret(), Some(heard));
        n.unlink(1, 2);
        n.engines[&2].set_verified(n.engines[&1].my_key(), true);
        n.link(1, 2);
        assert!(came(&n, 1) == Some((true, false)) && secrets(&n, 1).is_empty());
    }

    /// An old member has the room's secret only from another one's word. Someone they trust who made
    /// a secret of their own does not take its place: guests by the links that are out come in.
    #[test]
    fn trust_does_not_push_out_the_rooms_secret() {
        let mut n = people(&[(1, "A"), (2, "B"), (3, "D"), (4, "G")]);
        n.link(1, 2);
        let secret = n.engines[&1].invite_secret().unwrap();
        n.pump();
        n.engines[&3].invite_secret().unwrap();
        n.link(2, 3);
        trust_each_other(&n, 2, 3);
        n.unlink(2, 3);
        n.link(2, 3);
        assert_eq!(secrets(&n, 2), [secret.clone()]);
        n.engines[&4].came_with_secret(&secret);
        n.link(2, 4);
        assert_eq!(came(&n, 2), Some((true, false)));
        // One whose code was compared weighs more than one only heard of.
        let mut m = people(&[(1, "A"), (2, "C")]);
        let made = m.engines[&1].invite_secret().unwrap();
        m.engines[&2].write(|s| s.keep_secrets(&room_conv("r"), &[crate::secret::new_secret()], Source::Heard)).unwrap();
        for (x, y) in [(1, 2), (2, 1)] {
            m.engines[&x].set_verified(m.engines[&y].my_key(), true);
        }
        m.link(1, 2);
        assert_eq!(m.engines[&2].invite_secret(), Some(made));
        // Trusting the one it is from makes it sure.
        n.engines[&2].trust("A", n.engines[&1].my_key());
        n.engines[&2].on_frame(1, &frame(&Frame::Secrets { secrets: vec![secret.clone()] }));
        assert_eq!(n.engines[&2].read(|s| s.sure_secrets(n.engines[&2].room())).unwrap(), [secret]);
    }

    /// A secret that comes between someone's proof and the end of their handshake counts for them.
    #[cfg(pq)]
    #[test]
    fn a_secret_that_comes_during_a_handshake_counts() {
        let mut n = people(&[(1, "A")]);
        for (id, name) in [(2, "C"), (3, "N")] {
            n.add(id, name, "r", SqliteStore::memory().unwrap(), pq_id());
        }
        n.link(1, 2);
        let secret = crate::secret::new_secret();
        n.engines[&3].came_with_secret(&secret);
        n.links.insert((2, 3));
        n.engines[&2].link_open(3);
        n.engines[&3].link_open(2);
        // Up to N's proof at C, with N's `Ready` still on its way.
        let mut ready = vec![];
        loop {
            let Some((from, to, f)) = n.queue.lock().unwrap().pop_front() else { break };
            if (from, to) == (3, 2) && f.contains("sealed") {
                ready.push(f);
            } else {
                n.engines[&to].on_frame(from, &f);
            }
        }
        n.engines[&2].on_frame(1, &frame(&Frame::Secrets { secrets: vec![secret] }));
        assert!(!ready.is_empty());
        assert_eq!(came(&n, 2), Some((true, false)), "A only");
        n.events[&2].lock().unwrap().clear();
        ready.iter().for_each(|f| n.engines[&2].on_frame(3, f));
        assert_eq!(came(&n, 2), Some((true, false)));
    }

    /// Who learns the secret on a link that is there already is let in on it, with nothing to press
    /// and no link made anew.
    #[test]
    fn who_hears_the_secret_later_is_let_in_at_once() {
        let room = room_conv("r");
        let mut n = people(&[(1, "A"), (2, "C"), (3, "N")]);
        n.link(1, 2);
        n.unlink(1, 2);
        let secret = n.engines[&1].invite_secret().unwrap();
        n.engines[&3].came_with_secret(&secret);
        n.link(1, 3);
        // N meets C before C met A again.
        n.link(2, 3);
        assert_eq!((came(&n, 2), came(&n, 3)), (Some((true, false)), Some((false, true))));
        n.engines[&2].send(&room, "hi", None).unwrap();
        n.pump();
        assert!(n.texts(3, &room).is_empty() && n.engines[&3].uninvited(2));
        n.link(1, 2);
        assert_eq!(secrets(&n, 2), [secret.clone()]);
        assert!(!n.engines[&3].uninvited(2));
        assert!(n.events[&3].lock().unwrap().iter().any(|e| matches!(e, Event::Invited { peer: 2, name, .. } if name == "C")));
        assert_eq!(n.texts(3, &room), ["hi"]);
        n.unlink(2, 3);
        n.link(2, 3);
        assert_eq!(came(&n, 3), Some((true, false)), "and known from then on");
        // The other way round: the one who waits opens the link they were sent.
        let mut n = people(&[(1, "A"), (2, "D")]);
        let secret = n.engines[&1].invite_secret().unwrap();
        n.link(1, 2);
        assert_eq!(came(&n, 1), Some((false, true)));
        n.engines[&2].came_with_secret(&secret);
        n.pump();
        n.engines[&2].send(&room, "me", None).unwrap();
        n.pump();
        assert_eq!(n.texts(1, &room), ["me"]);
        // And the one who holds them comes to know the secret they had shown.
        let mut n = people(&[(1, "A"), (2, "D")]);
        n.engines[&1].invite_secret().unwrap();
        let other = crate::secret::new_secret();
        n.engines[&2].came_with_secret(&other);
        n.link(1, 2);
        assert!(n.engines[&1].uninvited(2));
        n.engines[&1].with_secrets(|s, room| s.keep_secrets(room, std::slice::from_ref(&other), Source::Sure));
        assert!(!n.engines[&1].uninvited(2));
    }

    /// Who waits cannot keep us busy: the same tags again are passed over, and other ones are
    /// looked at a set number of times on one link.
    #[test]
    fn secrets_shown_without_end_are_not_looked_at() {
        for (same, waits) in [(true, false), (false, true)] {
            let mut n = people(&[(1, "A"), (2, "N")]);
            let secret = n.engines[&1].invite_secret().unwrap();
            n.link(1, 2);
            assert!(n.engines[&1].uninvited(2));
            for i in 0..=MAX_SHOWN {
                n.engines[&1].on_frame(2, &frame(&Frame::Invited { room: vec![if same { "x".into() } else { format!("x{i}") }] }));
            }
            n.engines[&2].came_with_secret(&secret);
            n.pump();
            assert_eq!(n.engines[&1].uninvited(2), waits, "the same: {same}");
        }
    }

    /// A direct connection is no room: it has no secret, and takes none.
    #[test]
    fn a_direct_connection_has_no_secret() {
        let mut n = Net::new();
        for id in [1, 2] {
            n.add(id, "A", "direct-x", SqliteStore::memory().unwrap(), Identity::generate());
        }
        assert_eq!(n.engines[&1].invite_secret(), None);
        assert!(secrets(&n, 1).is_empty());
        n.engines[&2].came_with_secret(&crate::secret::new_secret());
        assert!(secrets(&n, 2).is_empty());
        n.link(1, 2);
        assert_eq!(came(&n, 1), Some((true, false)));
    }

    /// With `admit_by_app` a trusted member waits for `admit` too, also a new one on a link made
    /// anew.
    #[test]
    fn the_app_lets_members_in() {
        let room = room_conv("r");
        let mut n = Net::new();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.engines[&1].admit_by_app();
        n.link(1, 2);
        n.engines[&2].send(&room, "hi", None).unwrap();
        n.pump();
        assert!(n.texts(1, &room).is_empty() && n.engines[&1].peers().is_empty());
        let key = n.engines[&2].my_key().to_string();
        n.engines[&1].admit(2, &key, "B");
        n.pump();
        assert_eq!(n.texts(1, &room), ["hi"]);
        n.unlink(1, 2);
        n.link(1, 2);
        assert!(n.engines[&1].peers().is_empty(), "each link anew");
    }

    /// A catch-up asks for and sends each message once (nothing is asked back that was not
    /// missed), also after the user lets someone in.
    #[test]
    fn a_catch_up_sends_each_message_once() {
        let room = room_conv("r");
        for held in [false, true] {
            let mut n = Net::new();
            n.add(1, "A", "r", SqliteStore::memory().unwrap(), Identity::generate());
            n.add(2, "B", "r", SqliteStore::memory().unwrap(), Identity::generate());
            n.link(1, 2);
            for i in 0..5 {
                n.engines[&1].send(&room, &format!("m{i}"), None).unwrap();
            }
            n.pump();
            n.add(3, if held { "B" } else { "C" }, "r", SqliteStore::memory().unwrap(), Identity::generate());
            n.log.lock().unwrap().clear();
            n.link(1, 3);
            if held {
                let key = n.engines[&3].my_key().to_string();
                n.engines[&1].admit(3, &key, "B");
                n.pump();
            }
            assert_eq!(n.texts(3, &room).len(), 5);
            let msgs = n.log.lock().unwrap().iter().filter(|t| t.contains("\"k\":\"msg\"")).count();
            assert_eq!(msgs, 5, "held first: {held}");
        }
    }

    /// A catch-up still on its way as everyone's "have" is asked again: what is coming is not
    /// asked for again (each message of a big one was sent twice), and what never came is.
    #[test]
    fn a_resync_does_not_ask_for_what_is_on_its_way() {
        let room = room_conv("r");
        let is = |f: &str, k: &str| f.contains(&format!("\"k\":\"{k}\""));
        for lost in [false, true] {
            let mut n = Net::new();
            for (id, name) in [(1, "A"), (2, "B"), (3, "C")] {
                n.add(id, name, "r", SqliteStore::memory().unwrap(), Identity::generate());
            }
            n.link(1, 2);
            for i in 0..5 {
                n.engines[&1].send(&room, &format!("m{i}"), None).unwrap();
            }
            n.pump();
            n.clock.fetch_add(RESYNC_MS - 1000, Ordering::SeqCst);
            // C comes; delivered until the messages wait on A's side of the link.
            n.links.insert((1, 3));
            n.engines[&1].link_open(3);
            n.engines[&3].link_open(1);
            while !n.queue.lock().unwrap().iter().any(|(_, _, f)| is(f, "msg")) {
                let (from, to, f) = n.queue.lock().unwrap().pop_front().expect("no message was sent");
                n.engines[&to].on_frame(from, &f);
            }
            if lost {
                n.queue.lock().unwrap().clear();
                n.clock.fetch_add(ASK_AGAIN_MS, Ordering::SeqCst);
            }
            n.clock.fetch_add(1000, Ordering::SeqCst);
            n.engines[&3].tick();
            n.pump();
            assert_eq!(n.texts(3, &room).len(), 5, "lost: {lost}");
            let msgs = n.log.lock().unwrap().iter().filter(|f| is(f, "msg") && f.contains("\"live\":false")).count();
            assert_eq!(msgs, 5, "lost: {lost}");
        }
    }

    /// A hello from before 0.5 gets nothing: no proof of ours, no member, whatever it signs.
    #[test]
    fn a_hello_from_before_0_5_is_not_taken() {
        let mut n = Net::new();
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.engines[&1].link_open(9);
        n.queue.lock().unwrap().clear();
        let key = Identity::generate().public();
        n.engines[&1].on_frame(9, &frame(&Frame::Hello { key, name: "B".into(), nonce: "00".repeat(16), v: 0, pq: None }));
        n.engines[&1].on_frame(9, &frame(&Frame::Proof { sig: "00".into(), v: 0, pq: None, room: vec![] }));
        assert!(n.queue.lock().unwrap().is_empty() && n.engines[&1].peers().is_empty());
        assert!(matches!(n.events[&1].lock().unwrap()[..], [Event::TooOld { peer: 9 }]), "the links are told");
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
        let dir = crate::test_folder::Folder::new("catch-up");
        let mut n = Net::new();
        let (a, b, c) = ids();
        let (ka, kb) = (a.public(), b.public());
        let cpath = dir.join("chat.db");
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
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: by_c.clone(), live: true, folded: false }));
        // Unasked "synced" message: refused.
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: by_c, live: false, folded: false }));
        // Changed text under A's signature: refused.
        let mut forged = n.engines[&1].me.write(&room, "A", now, "real", None, vec![]);
        forged.text = "fake".into();
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: forged, live: true, folded: false }));
        // Another room's message: refused.
        let other = n.engines[&1].me.write(&room_conv("q"), "A", now, "elsewhere", None, vec![]);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: other, live: true, folded: false }));
        // Older than kept: refused.
        let old = n.engines[&1].me.write(&room, "A", now - 31 * DAY_MS, "old", None, vec![]);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: old, live: true, folded: false }));
        assert!(n.texts(2, &room).is_empty());
        assert!(n.engines[&2].history(&room_conv("q"), None, 10).is_empty());
    }

    /// Nobody writes under another's name: a live message carries the name its sender proved; a
    /// synced one under a name known here with another key (or ours) shows its author's key,
    /// until the user trusts it. No message is lost for it.
    #[test]
    fn a_message_under_anothers_name_is_not_shown_as_theirs() {
        let room = room_conv("r");
        let mut n = Net::new();
        let (a, b, zed) = ids();
        let (a_key, zed_key) = (a.public(), zed.public());
        let start = &zed_key[..8];
        let now = n.clock.load(Ordering::SeqCst);
        // What C has kept.
        let mut kept = SqliteStore::memory().unwrap();
        for (i, m) in [
            zed.write(&room, "\u{0412}", now, "as B", None, vec![]),
            zed.write(&room, "a", now, "as us", None, vec![]),
            zed.write(&room, "\u{200b}", now, "as nobody", None, vec![]),
            zed.write(&room, "\u{202e}Zed before", now, "renamed", None, vec![]),
            b.write(&room, "B", now, "B itself", None, vec![]),
            a.write(&room, "B", now, "ours, once B", None, vec![]),
        ]
        .iter()
        .enumerate()
        {
            assert!(kept.add(m).unwrap(), "{i}");
        }
        let dm = zed.write(&dm_conv(&a_key, &zed_key), "B", now, "private", None, vec![]);
        let live = |name: &str, text: &str| frame(&Frame::Msg { m: zed.write(&room, name, now, text, None, vec![]), live: true, folded: false });
        let frames = [live("B", "live as B"), live("Nobody", "live as nobody"), live("ZED", "live as Zed")];
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.add(3, "C", "r", kept, Identity::generate());
        n.add(4, "Zed", "r", SqliteStore::memory().unwrap(), zed);
        n.link(1, 2);
        n.link(1, 4);
        for f in &frames {
            n.engines[&1].on_frame(4, f);
        }
        assert_eq!(n.texts(1, &room), ["live as Zed"]);
        n.link(1, 3);
        let e = &n.engines[&1];
        let shown: HashMap<String, String> = e.history(&room, None, 100).iter().map(|m| (m.text.clone(), e.name_shown(m))).collect();
        let want = [
            ("live as Zed", "ZED".to_string()),
            ("as B", format!("\u{0412} · {start}")),
            ("as us", format!("a · {start}")),
            ("as nobody", start.to_string()),
            ("renamed", "Zed before".to_string()),
            ("B itself", "B".to_string()),
            ("ours, once B", "B".to_string()),
        ];
        assert_eq!(shown, want.map(|(t, n)| (t.to_string(), n)).into());
        // The names of the message's own room, whichever engine shows it.
        let other = Engine::new(Identity::generate(), "D", room_conv("q"), Box::new(SqliteStore::memory().unwrap()), |_, _| {}, |_| {});
        other.write(|s| s.add_name_key(&room, "b", "another")).unwrap();
        let m = e.history(&room, None, 100).into_iter().find(|m| m.text == "B itself").unwrap();
        assert_ne!(other.name_shown(&m), "B");
        // A private chat: the same through any engine, also one of a room where nobody is known.
        assert_eq!(e.name_shown(&dm), format!("B · {start}"));
        assert_eq!(other.name_shown(&dm), format!("B · {start}"));
        // Someone else's key start written into a name does not pass for the mark.
        assert_eq!(e.person_name("B · 1a2b3c4d", &zed_key), format!("B · 1a2b3c4d · {start}"));
        assert_eq!(e.person_name("Zed 1a2b3c4d", &zed_key), "Zed 1a2b3c4d");
        let direct = room_conv("direct-1");
        e.write(|s| s.add_name_key(&direct, "b", &zed_key)).unwrap();
        assert_eq!(e.name_shown(&dm), format!("B · {start}"), "a direct connection's names say nothing");
        // Trusted: it is theirs too.
        e.trust("B", &zed_key);
        assert_eq!(e.name_shown(&dm), "B");
        // Ours is not, also for one let in under it.
        e.trust("A", &zed_key);
        assert_eq!(e.person_name("A", &zed_key), format!("A · {start}"));
    }

    #[test]
    fn unproven_link_carries_nothing() {
        let mut n = Net::new();
        let (a, b, _) = ids();
        let ka = a.public();
        n.add(2, "B", "r", SqliteStore::memory().unwrap(), b);
        n.links.insert((1, 2));
        // Someone says they are A (A's key) but cannot sign for it.
        n.engines[&2].on_frame(1, &frame(&Frame::Hello { key: ka, name: "A".into(), nonce: "n".into(), v: 2, pq: None }));
        n.engines[&2].on_frame(1, &frame(&Frame::Proof { sig: Identity::generate().sign(b"whatever"), v: 2, pq: None, room: vec![] }));
        let now = n.clock.load(Ordering::SeqCst);
        n.engines[&2].on_frame(1, &frame(&Frame::Msg { m: a.write(&room_conv("r"), "A", now, "x", None, vec![]), live: true, folded: false }));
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
    /// told once, then read back. Returns the slowest of the reads.
    fn reads_during_a_slow_write() -> Duration {
        let dir = crate::test_folder::Folder::new("slow");
        let mut n = Net::new();
        let (a, b, _) = ids();
        let path = dir.join("chat.db");
        n.add(1, "A", "r", SqliteStore::memory().unwrap(), a);
        n.add(2, "B", "r", SqliteStore::open(&path).unwrap(), b);
        n.link(1, 2);
        {
            let e = Arc::get_mut(n.engines.get_mut(&2).unwrap()).unwrap();
            e.write_slow = Some(Duration::from_millis(600));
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
        worst
    }

    use std::time::{Duration, Instant};

    #[test]
    fn reads_do_not_wait_for_a_store_write() {
        // One of three: another program can make a read slow, but one that waits is slow each time.
        let quick = (0..3).any(|_| {
            let took = reads_during_a_slow_write();
            eprintln!("slowest read during a 600 ms write: {} ms", took.as_millis());
            took < Duration::from_millis(150)
        });
        assert!(quick, "waited three times");
    }

    /// What a member says of themselves while they wait to be let in holds once they are; and our
    /// other device is heard under whatever name it is here.
    #[test]
    fn what_was_said_while_waiting_is_taken() {
        let me = Identity::generate();
        let mut n = Net::new();
        n.add(1, "PC", "r", SqliteStore::memory().unwrap(), me.clone());
        n.add(2, "phone", "r", SqliteStore::memory().unwrap(), me);
        n.engines[&1].admit_by_app();
        n.engines[&2].set_here(false);
        n.engines[&2].set_busy(Some(7), true);
        n.link(1, 2);
        n.pump();
        let (pc, key) = (n.engines[&1].clone(), n.engines[&1].my_key().to_string());
        let busy = |n: &Net| n.events[&1].lock().unwrap().iter().any(|e| matches!(e, Event::Busy { since: Some(7), .. }));
        assert!(!busy(&n) && pc.devices().is_empty(), "not let in yet");
        pc.admit(2, &key, "phone");
        n.pump();
        assert!(busy(&n), "said before it was let in");
        assert!(pc.active_keys().is_empty(), "not in front of it");
        n.engines[&2].send(&room_conv("r"), "from the phone", None).unwrap_err();
        n.add(3, "Bob", "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.link(2, 3);
        n.pump();
        n.engines[&2].send(&room_conv("r"), "from the phone", None).unwrap();
        n.pump();
        assert_eq!(pc.history(&room_conv("r"), None, 9).len(), 1, "a live one, under another name of ours");
    }

    /// A room of A (1), C (3) and Dan (5), with a secret or not, met a minute ago; Eve (4) has shown up
    /// under `name` and Dan alone let her in.
    fn let_in_by_dan(secret: bool, name: &str) -> (Net, String) {
        let mut n = people(&[(1, "A"), (3, "C"), (5, "Dan")]);
        // (When a name was kept is by the real clock.)
        n.clock.store(crate::now_ms(), Ordering::SeqCst);
        for (a, b) in [(1, 3), (1, 5), (3, 5)] {
            n.link(a, b);
        }
        if secret {
            n.engines[&1].invite_secret().unwrap();
            n.pump();
        }
        n.clock.fetch_add(60_000, Ordering::SeqCst);
        n.add(4, name, "r", SqliteStore::memory().unwrap(), Identity::generate());
        n.link(5, 4);
        let eve = n.engines[&4].my_key().to_string();
        n.engines[&5].trust(name, &eve);
        n.engines[&5].admit(4, &eve, name);
        n.pump();
        (n, eve)
    }

    fn say(n: &Net, id: PeerId, text: &str) -> Message {
        n.clock.fetch_add(1000, Ordering::SeqCst);
        let m = n.engines[&id].send(&room_conv("r"), text, None).unwrap();
        n.pump();
        m
    }

    fn again(n: &mut Net, a: PeerId, b: PeerId) {
        n.unlink(a, b);
        n.link(a, b);
    }

    fn folded(n: &Net, id: PeerId) -> Vec<String> {
        n.engines[&id].history_all(&room_conv("r"), None, 100).into_iter().filter(|(_, f)| *f).map(|(m, _)| m.text).collect()
    }

    fn told_of(n: &Net, id: PeerId, text: &str) -> usize {
        n.events[&id].lock().unwrap().iter().filter(|e| matches!(e, Event::Message { msg, .. } if msg.text == text)).count()
    }

    /// What someone we have not let in wrote is folded also when a member who did passes it on: not
    /// listed, found, counted or told of. It is kept, so that the chats agree. Once they are let in
    /// it is a message like any other, and new.
    #[test]
    fn what_one_not_let_in_wrote_is_folded_whoever_passes_it_on() {
        let room = room_conv("r");
        // (Whether she is at our door too says the same.)
        for (secret, name, at_door) in [(true, "Eve", true), (true, "Eve", false), (true, "C", true), (false, "C", true), (false, "C", false)] {
            let what = format!("secret {secret}, as {name}, at our door {at_door}");
            let (mut n, eve) = let_in_by_dan(secret, name);
            if at_door {
                n.link(1, 4);
            }
            say(&n, 4, "from eve");
            say(&n, 5, "from dan");
            again(&mut n, 1, 5);
            let a = n.engines[&1].clone();
            assert_eq!(n.texts(1, &room), ["from dan"], "{what}");
            assert_eq!(folded(&n, 1), ["from eve"], "{what}");
            assert!(a.search(&crate::Search { text: "eve".into(), ..Default::default() }, 9).is_empty(), "{what}");
            assert_eq!((a.unread(), told_of(&n, 1, "from eve")), (vec![(room.clone(), 1)], 0), "{what}");
            // Not asked for again.
            n.log.lock().unwrap().clear();
            again(&mut n, 1, 5);
            assert!(!n.log.lock().unwrap().iter().any(|f| f.contains("from eve")), "{what}: the chats agree");
            // Trusted, here or not.
            a.trust(name, &eve);
            assert_eq!(n.texts(1, &room), ["from eve", "from dan"], "{what}");
            assert_eq!((folded(&n, 1).len(), a.unread(), told_of(&n, 1, "from eve")), (0, vec![(room.clone(), 2)], 1), "{what}");
            // And what they write from then on.
            say(&n, 4, "more");
            again(&mut n, 1, 5);
            assert!(n.texts(1, &room).contains(&"more".to_string()), "{what}");
        }
    }

    /// A friend who came by the invite while we were away is let in as we meet, and what they wrote
    /// with them.
    #[test]
    fn a_friend_with_the_invite_is_unfolded_as_we_meet() {
        let room = room_conv("r");
        let (mut n, _) = let_in_by_dan(true, "Eve");
        say(&n, 4, "hello all");
        again(&mut n, 1, 5);
        assert_eq!(folded(&n, 1), ["hello all"]);
        n.engines[&4].came_with_secret(&secrets(&n, 1)[0]);
        n.link(1, 4);
        assert_eq!((came(&n, 1), n.texts(1, &room)), (Some((true, false)), vec!["hello all".to_string()]));
        assert_eq!(told_of(&n, 1, "hello all"), 1);
    }

    /// In a room with no secret anyone new is taken as they come, and so is what they wrote. What was
    /// said before we came is any newcomer's to read, by whomever.
    #[test]
    fn whom_the_door_would_take_and_what_was_before_us_is_not_folded() {
        let room = room_conv("r");
        let (mut n, _) = let_in_by_dan(false, "Eve");
        say(&n, 4, "hi");
        again(&mut n, 1, 5);
        assert_eq!((n.texts(1, &room), folded(&n, 1).len()), (vec!["hi".to_string()], 0));

        let mut n = people(&[(1, "A"), (3, "C"), (5, "Dan")]);
        n.clock.store(crate::now_ms() - 3_600_000, Ordering::SeqCst);
        n.link(1, 5);
        let secret = n.engines[&5].invite_secret().unwrap();
        n.pump();
        say(&n, 1, "an hour ago");
        n.unlink(1, 5);
        n.clock.store(crate::now_ms() + 60_000, Ordering::SeqCst);
        n.engines[&3].came_with_secret(&secret);
        n.link(3, 5);
        assert_eq!((n.texts(3, &room), folded(&n, 3).len()), (vec!["an hour ago".to_string()], 0));
    }

    /// Our other device has what we have, folded where it is here, and says nothing of it as read.
    #[test]
    fn our_other_device_folds_the_same() {
        let room = room_conv("r");
        let (mut n, eve) = let_in_by_dan(true, "Eve");
        let me = n.engines[&1].me.clone();
        say(&n, 4, "from eve");
        say(&n, 5, "from dan");
        again(&mut n, 1, 5);
        n.add(2, "A", "r", SqliteStore::memory().unwrap(), me);
        n.link(1, 2);
        assert_eq!((n.texts(2, &room), folded(&n, 2)), (vec!["from dan".to_string()], vec!["from eve".to_string()]));
        // Looked at here, then trusted: not new.
        let id = n.engines[&1].history_all(&room, None, 9)[0].0.id.clone();
        n.engines[&1].looked_at(&[id]);
        n.engines[&1].trust("Eve", &eve);
        assert_eq!(n.engines[&1].unread(), [(room.clone(), 1)]);
        assert_eq!(n.engines[&2].unread(), [(room.clone(), 1)]);
        n.engines[&2].trust("Eve", &eve);
        assert_eq!(n.engines[&2].unread(), [(room, 2)]);
    }
}
