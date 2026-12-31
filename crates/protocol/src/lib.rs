//! Signaling messages between clients and the server, as JSON over WebSocket.
//! The server handles rooms, presence and subscriptions, and relays SDP/ICE between two
//! peers. Media never passes through it.

use serde::{Deserialize, Serialize};

pub mod make;
pub mod many;
pub mod push;

pub type PeerId = u64;

/// Limits in characters (not bytes).
pub const MAX_NAME_LEN: usize = 32;
pub const MAX_ROOM_LEN: usize = 64;
/// A room's display name; the room itself is its code (or, in older clients, its name).
pub const MAX_TITLE_LEN: usize = 48;
/// What a member says of its stream (`PeerInfo::about`).
pub const MAX_ABOUT_LEN: usize = 256;
/// SDP offers are a few KB; anything far larger is not signaling.
pub const MAX_PAYLOAD_LEN: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub id: PeerId,
    pub name: String,
    pub streaming: bool,
    /// The member asked not to be shown (`ClientMsg::SetHidden`). Told only to apps that know of
    /// this; to others such a member is not in the room at all.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// The member's app knows of hidden members (`Join::hidden` was there), so it and they can
    /// reach each other.
    #[serde(default, skip_serializing_if = "is_false")]
    pub meets_hidden: bool,
    /// What the member said of its stream (`ClientMsg::SetStreaming`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !b
}

impl PeerInfo {
    /// Whether the server tells this member of `other`. A hidden one is told of everybody.
    pub fn sees(&self, other: &PeerInfo) -> bool {
        !other.hidden || self.meets_hidden
    }

    /// Whether the server passes on what the two send each other.
    pub fn meets(&self, other: &PeerInfo) -> bool {
        self.sees(other) && other.sees(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    /// First message on a connection. `title` names a new room for everyone who joins it
    /// later (by code); it is ignored when the room already has one.
    Join {
        room: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Takes back our place after the connection broke: same id, nobody else told.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<Resume>,
        /// Into a room of `service` only: codes of rooms we are in on this server. One that
        /// opens only its owner's rooms opens these for who has one of them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pass: Vec<String>,
        /// Whether we come in hidden (`PeerInfo::hidden`), and that this app knows of hidden
        /// members; None: an app from before them, which is told of none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hidden: Option<bool>,
        /// For a room with a password: `make::lock` of it. Not needed to take a place back.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lock: Option<String>,
        /// Beside `resume`, after a break: what our place was like, for a server that has to make
        /// it anew (`Welcome::restored`). An older server passes it over.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        back: Option<Back>,
        /// This app goes where `ServerMsg::Moved` sends it; None: an app from before 0.6.5. In it,
        /// the addresses of this group's servers that did not answer just now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tried: Option<Vec<String>>,
    },
    /// Before `Join`: asks for a new room's code. The server answers with a task (`ServerMsg::Task`),
    /// and to the same with its `answer`, with `ServerMsg::Created`. A server before 0.7 answers with
    /// an error ("bad message"); it opens any code, or only its owner's.
    Create {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<u64>,
        /// The room is for those with its password, and opens once that is set (`Lock`).
        #[serde(default, skip_serializing_if = "is_false")]
        locked: bool,
    },
    /// Sets the password of a room made `locked`, or takes it off (None), whether in the room or not.
    /// `key`: from `ServerMsg::Created`. Answered with `ServerMsg::Locked`.
    Lock {
        room: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lock: Option<String>,
    },
    /// Leaving on purpose: the server drops us at once instead of keeping our place for a
    /// reconnect.
    Leave,
    /// Announces whether this peer offers a stream others can watch.
    /// `about`: what kind of stream it is, for the other apps: the server passes it on unread, so that
    /// new kinds need no new server. One longer than `MAX_ABOUT_LEN` is passed over.
    SetStreaming {
        streaming: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        about: Option<String>,
    },
    /// Hides us in the room, or shows us again. Only to a server whose Welcome says
    /// `can_hide`: an older one answers with an error.
    SetHidden { hidden: bool },
    /// Asks a streamer to start sending to us, optionally at a lower quality ("720p30 2000"),
    /// so the stream starts there instead of at the host's own quality first.
    Subscribe {
        streamer: PeerId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quality: Option<String>,
    },
    Unsubscribe { streamer: PeerId },
    /// Opaque message to one peer in the same room: offer, answer, ice, ping, pong.
    Signal { to: PeerId, kind: String, payload: String },
    /// Sent every second after joining. A reverse proxy in front of the server answers its
    /// WebSocket pings itself and keeps a dead client's connection open, which left ghosts
    /// in rooms; a client that sends this is dropped when it stops.
    Alive,
    /// Asks for a login to the server's relay (TURN), for a pair that found no direct path.
    /// Only to a server whose Welcome names a relay: an older one answers with an error.
    Relay,
}

/// What a client keeps from its Welcome to take its place back after a broken connection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub id: PeerId,
    pub token: String,
}

/// What a place was like as the connection broke (`ClientMsg::Join::back`). Whom it watched is
/// not said: once back it subscribes again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Back {
    /// Only this place will do: with it gone the join is refused (`PLACE_GONE`), and nobody sees
    /// someone new come and go.
    #[serde(skip_serializing_if = "is_false")]
    pub only: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub streaming: bool,
    /// Of the stream, as `ClientMsg::SetStreaming` says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// We asked for the relay: its rules are told to us when they change.
    #[serde(skip_serializing_if = "is_false")]
    pub relay: bool,
}

/// To an app that does not know `ServerMsg::Moved`: this server is being taken out of use.
pub const LEAVING: &str = "this server is going away, try again later";

/// The refusal of a `Back::only` whose place is gone.
pub const PLACE_GONE: &str = "that place is gone";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        id: PeerId,
        room: String,
        peers: Vec<PeerInfo>,
        /// The room's display name, if its first member gave one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Secret for `Join::resume`; servers before 0.1.6 send none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        /// The relay (TURN) this room may use and its rules; None: no relay (or a server
        /// that knows of none).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relay: Option<relay::Rules>,
        /// The server takes `Join::hidden` and `SetHidden`. Without it everyone sees us.
        #[serde(default, skip_serializing_if = "is_false")]
        can_hide: bool,
        /// Whether anyone may make a room here (`ClientMsg::Create`); None: a server before 0.7.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        can_create: Option<bool>,
        /// This server went down, or never had the room: it made our place anew from its token.
        /// Whoever is not in `peers` yet may be on the way back too (`GATHER`).
        #[serde(default, skip_serializing_if = "is_false")]
        restored: bool,
        /// Other servers of this one's group, the next for this room first: where to ask for it
        /// when this one does not answer.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        others: Vec<String>,
        /// The server has an SFU for us; None: it has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sfu: Option<Sfu>,
    },
    /// The room is on another server of the group (`wss://host/ws`): the answer to a `Join`, or
    /// comes to everyone in a room that goes there, with their places in it. Nothing comes after it.
    /// Only to an app that said `Join::tried`.
    Moved { to: String },
    /// To make a room, find the answer to this (`make::solve`): it is taken once, here.
    Task { task: String, bits: u32 },
    /// Answers `ClientMsg::Create`: nobody else has this code. The connection still waits for a `Join`.
    Created {
        room: String,
        /// Shows who made the room (`ClientMsg::Lock`): kept by that app, given to nobody.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Answers `ClientMsg::Lock`.
    Locked { room: String, locked: bool },
    PeerJoined { peer: PeerInfo },
    PeerUpdated { peer: PeerInfo },
    PeerLeft { id: PeerId },
    /// To a streamer: this viewer wants the stream, at this quality if given.
    SubscribeRequest {
        viewer: PeerId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quality: Option<String>,
    },
    /// To a streamer: this viewer no longer wants the stream, or left.
    UnsubscribeRequest { viewer: PeerId },
    Signal { from: PeerId, kind: String, payload: String },
    /// Answers `ClientMsg::Relay`, and comes again to everyone who asked when the rules
    /// change (then without `login`: the one they have stays, unless the level is `Off`).
    Relay {
        rules: relay::Rules,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        login: Option<relay::Login>,
    },
    Error { message: String },
}

/// A server that takes a stream once and gives it to all who watch. No server has one yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sfu {
    /// We may send our stream through it.
    #[serde(default)]
    pub publish: bool,
}

impl ClientMsg {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("serializable")
    }
}

impl ServerMsg {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("serializable")
    }
}

/// Error text for a message to a member who is not in the room (any more).
pub fn no_peer(id: PeerId) -> String {
    format!("{NO_PEER}{id}{IN_ROOM}")
}

/// Whom the error text `message` says is not in the room; None: it says something else.
pub fn is_no_peer(message: &str) -> Option<PeerId> {
    message.strip_prefix(NO_PEER)?.strip_suffix(IN_ROOM)?.parse().ok()
}

const NO_PEER: &str = "no peer ";
const IN_ROOM: &str = " in this room";

pub fn parse_client(s: &str) -> Result<ClientMsg, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

pub fn parse_server(s: &str) -> Result<ServerMsg, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

/// The relay (a TURN server) for pairs with no direct path. The signaling server says what may
/// go through it; the apps keep to that, since a pair's text, voice and stream share one
/// connection and the relay cannot tell them apart.
pub mod relay {
    use serde::{Deserialize, Serialize};

    /// Which way a pair tries first.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Order {
        /// The relay only after a direct connection and a punched hole both failed; from the
        /// relay the pair looks for a direct way again (`Rules::retry_secs`).
        #[default]
        DirectFirst,
        /// The relay at once, and it stays; a direct connection only when the relay fails.
        TurnFirst,
    }

    /// `Rules::retry_secs` and `retry_max_secs` when a server says none.
    pub const RETRY_SECS: u32 = 600;
    pub const RETRY_MAX_SECS: u32 = 3600;

    /// `Rules::phone_idle_secs` when a server says none.
    pub const PHONE_IDLE_SECS: u32 = 3600;

    /// `Rules::phone_hidden_secs` when a server says none.
    pub const PHONE_HIDDEN_SECS: u32 = 60;

    fn phone_idle_secs() -> u32 {
        PHONE_IDLE_SECS
    }

    fn phone_hidden_secs() -> u32 {
        PHONE_HIDDEN_SECS
    }

    /// The word after the version ("m/v") by which a phone says that it is one: "2 phone".
    pub const PHONE: &str = "phone";

    fn retry_secs() -> u32 {
        RETRY_SECS
    }

    fn retry_max_secs() -> u32 {
        RETRY_MAX_SECS
    }

    /// What may go through the relay. Direct connections are never limited by this.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Allow {
        #[serde(default)]
        pub chat: bool,
        #[serde(default)]
        pub voice: bool,
        #[serde(default)]
        pub stream: bool,
        /// The largest file, in bytes; 0: no files.
        #[serde(default)]
        pub max_file: u64,
        /// Streams to a phone, at most this many kbit/s; 0: only as `stream` says. A field of its
        /// own: an app from before it keeps to `stream` and sends nobody a full stream.
        #[serde(default)]
        pub phone_kbit: u32,
    }

    impl Allow {
        pub fn nothing(&self) -> bool {
            !self.chat && !self.voice && !self.stream && self.max_file == 0 && self.phone_kbit == 0
        }
    }

    /// How much of the month's traffic is gone.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum Level {
        #[default]
        Normal,
        /// Nearly used up: said to people, nothing changes yet.
        Warn,
        /// Less may go through (`Rules::allow` says what).
        Limited,
        /// Used up: no relay until the next period.
        Off,
    }

    /// A word from a newer server that this app does not know is taken for `careful`: it would
    /// fail the whole Welcome, and so the way into the room.
    fn known<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D, careful: T) -> Result<T, D::Error> {
        Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or(careful))
    }

    fn order<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Order, D::Error> {
        known(d, Order::DirectFirst)
    }

    fn level<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Level, D::Error> {
        known(d, Level::Limited)
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Rules {
        #[serde(default, deserialize_with = "order")]
        pub order: Order,
        /// How long a pair stays on the relay before it tries a direct connection beside it.
        #[serde(default = "retry_secs")]
        pub retry_secs: u32,
        /// Each direct connection found that way and lost again makes the next wait longer, up
        /// to this.
        #[serde(default = "retry_max_secs")]
        pub retry_max_secs: u32,
        /// What may go through now, at the current level.
        #[serde(default)]
        pub allow: Allow,
        #[serde(default, deserialize_with = "level")]
        pub level: Level,
        /// Percent of the period's traffic used; None: no limit set, or not known yet.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub used_pct: Option<u32>,
        /// When the period starts over (unix seconds), with a limit set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub resets: Option<u64>,
        /// A phone that watches under `Allow::phone_kbit` and was not touched for this long asks whether
        /// someone still watches; 0: never.
        #[serde(default = "phone_idle_secs")]
        pub phone_idle_secs: u32,
        /// One with its screen locked, or the app in the background, for this long stops; 0: never.
        #[serde(default = "phone_hidden_secs")]
        pub phone_hidden_secs: u32,
    }

    impl Default for Rules {
        fn default() -> Self {
            Self { order: Order::default(), retry_secs: RETRY_SECS, retry_max_secs: RETRY_MAX_SECS, allow: Allow::default(), level: Level::default(), used_pct: None, resets: None, phone_idle_secs: PHONE_IDLE_SECS, phone_hidden_secs: PHONE_HIDDEN_SECS }
        }
    }

    /// A login to the relay. Never logged: `Debug` leaves the secret out.
    #[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Login {
        /// `turn:host:port?transport=udp` and the like (RFC 7065).
        pub urls: Vec<String>,
        pub username: String,
        pub credential: String,
        /// Unix seconds; None: it does not end.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub ends: Option<u64>,
    }

    impl std::fmt::Debug for Login {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Login").field("urls", &self.urls).field("ends", &self.ends).finish_non_exhaustive()
        }
    }

    /// Error text for `ClientMsg::Relay` when no login could be had (the app tries later).
    pub const UNAVAILABLE: &str = "no relay login now";
    /// The room may not use the relay, or the server has none.
    pub const NOT_HERE: &str = "no relay for this room";
}

/// Temporary rooms. Their code is a token that carries the room's end time and a signature
/// only the server (and the owner's link maker) can make, so the server needs no storage:
/// it survives a restart. 20 symbols of Crockford base32 (100 bits): a 20-bit nonce, the
/// end as 35-bit unix seconds and a 45-bit truncated HMAC-SHA256. Ordinary codes have 12.
pub mod temp {
    pub const ABC: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    pub const LEN: usize = 20;
    pub const NONCE_BITS: u32 = 20;
    pub const END_BITS: u32 = 35;
    pub const MAC_BITS: u32 = 45;

    /// Error texts the server sends, which the app recognises (`ServerMsg::Error`).
    pub const ENDED: &str = "temporary room ended";
    pub const INVALID: &str = "invalid temporary room link";
    pub const OFF: &str = "temporary rooms are off on this server";
    /// The server opens only rooms its owner made (signed codes, and the rooms it lists).
    pub const OWNER_ONLY: &str = "this server opens only rooms made by its owner";

    /// Too much from one address (rooms made, wrong codes): it has to wait.
    pub const WAIT: &str = "too many tries, wait a little";
    /// Rooms are not made from this web page: only from the app and the sites the server names.
    pub const NOT_FROM_HERE: &str = "rooms on this server are not made from this page";

    /// The room asks for a password and got none. An app before 0.7 shows this text.
    pub const LOCKED: &str = "this room has a password: Backseat 0.7 or newer asks for it";
    pub const WRONG_PASSWORD: &str = "wrong password";
    /// The server does not have the room's password (never set, or lost): who made it sets it again.
    pub const NO_PASSWORD: &str = "this room waits for its maker to set the password";
    /// It has just started and does not know the passwords yet: the same again in a few seconds.
    pub const STARTING: &str = "the server is starting, try again";
    /// `ClientMsg::Lock` with another room's key, or for a room made without a password.
    pub const NOT_YOURS: &str = "only who made the room sets its password";

    /// A signed code's end that never comes (all its bits set: the year 3058): a lasting room
    /// made by the server's owner (`maketemp --forever`).
    pub const FOREVER: u64 = (1 << END_BITS) - 1;

    pub fn is_forever(ends: u64) -> bool {
        ends == FOREVER
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Parts {
        pub nonce: u32,
        /// Unix seconds.
        pub ends: u64,
        pub mac: u64,
    }

    /// A room anyone may make (STREAMER_OPEN_ROOMS): to the apps a lasting signed code, the server
    /// tells it from its owner's. The 65 bits a lasting code has beside its end are here 1 bit that
    /// says it has a password, 44 random, 5 that name the server it was made on (its home, among those
    /// that share a secret) and 15 of signature. All but the home have to be guessed to find
    /// someone's room, and among 100,000 rooms two get one code with a chance of 1 in 3500.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Open {
        pub locked: bool,
        pub home: u8,
        pub id: u64,
        pub mac: u32,
    }

    pub const OPEN_ID_BITS: u32 = 44;
    const HOME_BITS: u32 = 5;
    pub const MAX_HOME: u8 = (1 << HOME_BITS) - 1;
    pub const OPEN_MAC_BITS: u32 = 15;
    /// The part of `Open::id` that is not in `Parts::nonce`.
    const OPEN_LOW: u32 = MAC_BITS - HOME_BITS - OPEN_MAC_BITS;

    pub fn encode_open(o: Open) -> String {
        let id = (o.locked as u64) << OPEN_ID_BITS | o.id;
        encode(Parts { nonce: (id >> OPEN_LOW) as u32, ends: FOREVER, mac: ((id & ((1 << OPEN_LOW) - 1)) << HOME_BITS | o.home as u64) << OPEN_MAC_BITS | o.mac as u64 })
    }

    /// The signature is not checked: an owner's lasting code reads as one of these too.
    pub fn decode_open(room: &str) -> Option<Open> {
        let p = decode(room).filter(|p| is_forever(p.ends))?;
        let id = (p.nonce as u64) << OPEN_LOW | p.mac >> (HOME_BITS + OPEN_MAC_BITS);
        Some(Open { locked: id >> OPEN_ID_BITS == 1, home: (p.mac >> OPEN_MAC_BITS) as u8 & MAX_HOME, id: id & ((1 << OPEN_ID_BITS) - 1), mac: (p.mac & ((1 << OPEN_MAC_BITS) - 1)) as u32 })
    }

    /// Shaped like a temporary room's code (the signature is not checked).
    pub fn looks_temp(room: &str) -> bool {
        room.len() == LEN && room.bytes().all(|c| ABC.contains(&c))
    }

    pub fn decode(room: &str) -> Option<Parts> {
        if !looks_temp(room) {
            return None;
        }
        let v = room.bytes().fold(0u128, |v, c| (v << 5) | ABC.iter().position(|x| *x == c).unwrap() as u128);
        let mask = |bits: u32| (1u128 << bits) - 1;
        Some(Parts {
            nonce: ((v >> (END_BITS + MAC_BITS)) & mask(NONCE_BITS)) as u32,
            ends: ((v >> MAC_BITS) & mask(END_BITS)) as u64,
            mac: (v & mask(MAC_BITS)) as u64,
        })
    }

    pub fn encode(p: Parts) -> String {
        let mask = |bits: u32| (1u128 << bits) - 1;
        let v = ((p.nonce as u128 & mask(NONCE_BITS)) << (END_BITS + MAC_BITS)) | ((p.ends as u128 & mask(END_BITS)) << MAC_BITS) | (p.mac as u128 & mask(MAC_BITS));
        (0..LEN).rev().map(|i| ABC[((v >> (5 * i)) & 31) as usize] as char).collect()
    }

    /// What the signature covers.
    pub fn signed_bytes(nonce: u32, ends: u64) -> Vec<u8> {
        let mut b = b"backseat-temp-v1:".to_vec();
        b.extend_from_slice(&nonce.to_be_bytes());
        b.extend_from_slice(&ends.to_be_bytes());
        b
    }

    /// When a temporary room ends (unix seconds), or None for any other room (a lasting
    /// signed one too).
    pub fn ends(room: &str) -> Option<u64> {
        decode(room).map(|p| p.ends).filter(|e| !is_forever(*e))
    }

    pub fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
    }
}

/// Rooms the apps make for themselves, named by what they are for: no person sees them or is
/// invited there. The server keeps them small, so that they are of no use as ordinary rooms.
/// An older server takes them for ordinary ones.
pub mod service {
    use super::temp::ABC;

    /// "Add a phone": the profile's way to another device (`chat::handover`).
    pub const HANDOVER: &str = "handover-";
    /// Where one person's devices meet (`chat::handover::devices_room`).
    pub const DEVICES: &str = "devices-";
    /// Symbols after the prefix.
    const LEN: usize = 12;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Handover,
        Devices,
    }

    impl Kind {
        /// Two in a handover, and one more: a second device that read the code is noticed, and
        /// ends it.
        pub fn max_members(self) -> usize {
            match self {
                Kind::Handover => 3,
                Kind::Devices => 8,
            }
        }
    }

    /// Offers and answers of one connection.
    pub const MAX_PAYLOAD_LEN: usize = 32 * 1024;
    pub const MAX_MSGS_PER_SEC: u32 = 100;
    /// Codes looked at in `Join::pass`.
    pub const MAX_PASS: usize = 64;

    /// What `room` is for; None: an ordinary room.
    pub fn kind(room: &str) -> Option<Kind> {
        let is = |prefix| room.strip_prefix(prefix).is_some_and(|c: &str| c.len() == LEN && c.bytes().all(|b| ABC.contains(&b)));
        [(HANDOVER, Kind::Handover), (DEVICES, Kind::Devices)].into_iter().find(|(p, _)| is(*p)).map(|(_, k)| k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_words_of_a_newer_server_do_not_keep_us_out() {
        let ServerMsg::Welcome { peers, relay: Some(r), sfu, .. } = parse_server(r#"{"type":"welcome","id":1,"room":"r","peers":[{"id":2,"name":"A","streaming":true,"about":"friends","new":[1]}],"relay":{"order":"by_moon","level":"frozen","allow":{"chat":true}},"sfu":{"publish":true,"kind":"new"}}"#).unwrap() else { panic!() };
        assert_eq!((r.order, r.level, r.allow.chat), (relay::Order::DirectFirst, relay::Level::Limited, true));
        assert_eq!((sfu, peers[0].about.as_deref()), (Some(Sfu { publish: true }), Some("friends")));
        let r: relay::Rules = serde_json::from_str(r#"{"order":"turn_first","level":"off"}"#).unwrap();
        assert_eq!((r.order, r.level), (relay::Order::TurnFirst, relay::Level::Off));
    }

    #[test]
    fn service_rooms_are_known_by_their_names() {
        use service::{kind, Kind};
        assert_eq!(kind("handover-GT7GSGEHZY96"), Some(Kind::Handover));
        assert_eq!(kind("devices-GT7GSGEHZY96"), Some(Kind::Devices));
        for other in ["GT7GSGEHZY96", "devices-", "devices-gt7gsgehzy96", "devices-GT7GSGEHZY9", "devices-GT7GSGEHZY966", "handover-devices-GT7G", "Devices-GT7GSGEHZY96"] {
            assert_eq!(kind(other), None, "{other}");
        }
    }

    #[test]
    fn who_is_not_in_the_room_is_read_from_the_error() {
        // The text of the servers that run: it may not change.
        assert_eq!(no_peer(42), "no peer 42 in this room");
        assert_eq!(is_no_peer(&no_peer(42)), Some(42));
        for other in ["no peer  in this room", "no peer x in this room", "no peer 42", "peer 42 is not streaming", relay::NOT_HERE, temp::ENDED, ""] {
            assert_eq!(is_no_peer(other), None, "{other}");
        }
    }

    /// What a place was like is said only beside one, and what older sides write is unchanged.
    #[test]
    fn a_place_on_the_way_back() {
        let back = Back { only: true, streaming: true, about: None, relay: false };
        let join = |back| ClientMsg::Join { room: "r".into(), name: "n".into(), title: None, resume: None, pass: vec![], hidden: None, lock: None, back, tried: None };
        assert_eq!(join(None).to_json(), r#"{"type":"join","room":"r","name":"n"}"#);
        assert_eq!(join(Some(back.clone())).to_json(), r#"{"type":"join","room":"r","name":"n","back":{"only":true,"streaming":true}}"#);
        assert_eq!(parse_client(&join(Some(back.clone())).to_json()).unwrap(), join(Some(back)));
        // As the web app writes it, and with something newer in it.
        assert_eq!(parse_client(r#"{"type":"join","room":"r","name":"n","back":{"newer":1}}"#).unwrap(), join(Some(Back::default())));
        let w = |restored| ServerMsg::Welcome { id: 1, room: "r".into(), peers: vec![], title: None, token: None, relay: None, can_hide: false, can_create: None, restored, others: vec![], sfu: None };
        assert_eq!(w(false).to_json(), r#"{"type":"welcome","id":1,"room":"r","peers":[]}"#);
        assert_eq!(parse_server(&w(true).to_json()).unwrap(), w(true));
    }

    #[test]
    fn round_trip() {
        let m = ClientMsg::Signal { to: 3, kind: "offer".into(), payload: "v=0\r\n".into() };
        assert_eq!(parse_client(&m.to_json()).unwrap(), m);
        let s = ServerMsg::Welcome { id: 1, room: "r".into(), peers: vec![], title: Some("Friends".into()), token: Some("t".into()), relay: None, can_hide: false, can_create: None, restored: false, others: vec![], sfu: None };
        assert_eq!(parse_server(&s.to_json()).unwrap(), s);
    }

    #[test]
    fn wire_format_is_tagged() {
        let m = ClientMsg::Subscribe { streamer: 7, quality: None };
        assert_eq!(m.to_json(), r#"{"type":"subscribe","streamer":7}"#);
        let q = ClientMsg::Subscribe { streamer: 7, quality: Some("720p30 2000".into()) };
        assert_eq!(parse_client(&q.to_json()).unwrap(), q);
        // Older clients without the field still parse.
        assert_eq!(parse_client(r#"{"type":"subscribe","streamer":7}"#).unwrap(), m);
        assert_eq!(
            parse_client(r#"{"type":"join","room":"r","name":"n"}"#).unwrap(),
            ClientMsg::Join { room: "r".into(), name: "n".into(), title: None, resume: None, pass: vec![], hidden: None, lock: None, back: None, tried: None }
        );
        assert_eq!(parse_client(r#"{"type":"create"}"#).unwrap(), ClientMsg::Create { answer: None, locked: false });
        assert!(matches!(parse_server(r#"{"type":"welcome","id":1,"room":"r","peers":[]}"#).unwrap(), ServerMsg::Welcome { title: None, .. }));
    }

    #[test]
    fn who_does_not_hide_writes_what_older_ones_know() {
        let p = |hidden, meets_hidden| PeerInfo { id: 1, name: "n".into(), streaming: false, hidden, meets_hidden, about: None };
        assert_eq!(ServerMsg::PeerJoined { peer: p(false, false) }.to_json(), r#"{"type":"peer_joined","peer":{"id":1,"name":"n","streaming":false}}"#);
        assert_eq!(serde_json::from_str::<PeerInfo>(r#"{"id":1,"name":"n","streaming":false}"#).unwrap(), p(false, false));
        assert_eq!(serde_json::from_str::<PeerInfo>(&serde_json::to_string(&p(true, true)).unwrap()).unwrap(), p(true, true));
        // Only a hidden one and an app that knows of none are kept apart.
        for (a, b, meet) in [(p(false, false), p(false, false), true), (p(true, true), p(false, true), true), (p(true, true), p(true, true), true), (p(true, true), p(false, false), false)] {
            assert_eq!((a.meets(&b), b.meets(&a)), (meet, meet), "{a:?} {b:?}");
        }
    }

    #[test]
    fn relay_messages() {
        assert_eq!(parse_client(r#"{"type":"relay"}"#).unwrap(), ClientMsg::Relay);
        let login = relay::Login { urls: vec!["turn:t.example:3478?transport=udp".into()], username: "user-name".into(), credential: "s3cret".into(), ends: Some(5) };
        let rules = relay::Rules { allow: relay::Allow { chat: true, voice: true, stream: false, max_file: 50_000_000, phone_kbit: 4000 }, level: relay::Level::Warn, used_pct: Some(81), ..Default::default() };
        let m = ServerMsg::Relay { rules: rules.clone(), login: Some(login) };
        assert_eq!(parse_server(&m.to_json()).unwrap(), m);
        // A log line with the message never shows the login.
        let shown = format!("{m:?}");
        assert!(!shown.contains("s3cret") && !shown.contains("user-name"), "{shown}");
        // A server without a relay writes the Welcome older clients know.
        let w = |relay| ServerMsg::Welcome { id: 1, room: "r".into(), peers: vec![], title: None, token: None, relay, can_hide: false, can_create: None, restored: false, others: vec![], sfu: None };
        assert_eq!(w(None).to_json(), r#"{"type":"welcome","id":1,"room":"r","peers":[]}"#);
        assert_eq!(parse_server(&w(Some(rules.clone())).to_json()).unwrap(), w(Some(rules)));
        // An app from before a new rule passes it over, and keeps to those it knows.
        let r: relay::Rules = serde_json::from_str(r#"{"allow":{"chat":true,"phone_kbit":4000,"later":1},"later":{}}"#).unwrap();
        assert_eq!((r.allow.chat, r.allow.stream, r.allow.phone_kbit, r.phone_idle_secs, r.phone_hidden_secs), (true, false, 4000, 3600, 60));
        // Rules with parts missing allow nothing.
        let r = serde_json::from_str::<relay::Rules>("{}").unwrap();
        assert!(r.allow.nothing() && r == relay::Rules::default());
    }

    #[test]
    fn temp_code_round_trip() {
        let p = temp::Parts { nonce: 0xABCDE, ends: 1_800_000_000, mac: (1 << 45) - 3 };
        let c = temp::encode(p);
        assert_eq!(c.len(), 20);
        assert!(temp::looks_temp(&c));
        assert_eq!(temp::decode(&c), Some(p));
        assert_eq!(temp::ends(&c), Some(1_800_000_000));
        // An ordinary 12-symbol code is not one.
        assert_eq!(temp::ends("8TJB5QCWEATF"), None);
    }
}

/// A member's name as shown: at most `max` characters, no control, invisible or
/// text-direction ones, runs of spaces as one (rounds 7-9 of the 0.5 review: names from a
/// peer or the server, shown and compared).
pub fn clean_name(name: &str, max: usize) -> String {
    let mut one = String::new();
    for c in name.chars().take(max) {
        if c.is_control() && !c.is_whitespace() || is_bidi(c) || is_invisible(c) || is_ignorable(c) {
            continue;
        }
        let c = if c.is_whitespace() { ' ' } else { c };
        if !(c == ' ' && (one.is_empty() || one.ends_with(' '))) {
            one.push(c);
        }
    }
    one.trim_end().to_string()
}

/// A character that shows as nothing or as a blank (zero-width ones, the byte-order mark, the
/// Hangul fillers, the empty Braille cell): ".exe" behind them hid in a name (round 2 of the
/// 0.5 review).
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200D}' | '\u{2060}'..='\u{2064}' | '\u{2800}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}')
}

/// Other characters that show as nothing (Unicode's default-ignorable ones not in
/// `is_invisible`: tags, variation selectors past U+FE0F, shorthand format controls...): "Bob"
/// with one of them is not another name (round 8 of the 0.5 review).
pub fn is_ignorable(c: char) -> bool {
    matches!(c, '\u{180E}' | '\u{206A}'..='\u{206F}' | '\u{FFF0}'..='\u{FFFB}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}' | '\u{13430}'..='\u{1343F}' | '\u{E0000}'..='\u{E0FFF}')
}

/// A text-direction mark (they make a name show other than it is).
pub fn is_bidi(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}
