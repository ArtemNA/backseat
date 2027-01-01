//! Temporary rooms: codes that carry their end time, signed with the owner's secret
//! (STREAMER_TEMP_SECRET), so the server keeps nothing and a restart changes nothing.
//! See `protocol::temp` for the layout.

use hmac::{Hmac, Mac};
use protocol::temp::{self, Open, Parts};
use sha2::Sha256;

/// The shortest secret accepted, in bytes.
pub const MIN_SECRET: usize = 16;

#[derive(Clone)]
pub struct TempKey(Vec<u8>);

impl TempKey {
    /// None for a secret too short to be one.
    pub fn new(secret: &[u8]) -> Option<Self> {
        (secret.len() >= MIN_SECRET).then(|| Self(secret.to_vec()))
    }

    /// From STREAMER_TEMP_SECRET; None when it is not set (temporary rooms are off).
    pub fn from_env() -> Result<Option<Self>, String> {
        match std::env::var("STREAMER_TEMP_SECRET") {
            Ok(s) if s.trim().is_empty() => Ok(None),
            Ok(s) => Self::new(s.trim().as_bytes()).map(Some).ok_or_else(|| format!("STREAMER_TEMP_SECRET is shorter than {MIN_SECRET} characters")),
            Err(_) => Ok(None),
        }
    }

    fn mac(&self, nonce: u32, ends: u64) -> u64 {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.0).expect("any key length");
        m.update(&temp::signed_bytes(nonce, ends));
        let out = m.finalize().into_bytes();
        u64::from_be_bytes(out[..8].try_into().unwrap()) >> (64 - temp::MAC_BITS)
    }

    fn handoff_mac(&self, parts: &[&[u8]]) -> Hmac<Sha256> {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.0).expect("any key length");
        m.update(b"backseat-handoff-v1:");
        parts.iter().for_each(|p| m.update(p));
        m
    }

    /// Signs what one server gives the next (`handoff`), in hex.
    pub(crate) fn sign(&self, parts: &[&[u8]]) -> String {
        self.handoff_mac(parts).finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub(crate) fn signed(&self, parts: &[&[u8]], mac: &str) -> bool {
        crate::push::unhex(mac).is_some_and(|m| self.handoff_mac(parts).verify_slice(&m).is_ok())
    }

    /// The secret of a place in `room` (`Join::resume`), which the next server knows for its own
    /// without being told of the place (`Config::restore_for`). It says when it was given.
    pub(crate) fn place_token(&self, room: &str, id: protocol::PeerId) -> String {
        let given = format!("{}.{}", crate::new_token(id), temp::now());
        format!("{given}.{}", self.sign(&[b"place:", id.to_string().as_bytes(), b":", given.as_bytes(), b":", room.as_bytes()]))
    }

    /// When `token` was given for that place (unix seconds), if it is one of `place_token`.
    pub(crate) fn placed(&self, room: &str, id: protocol::PeerId, token: &str) -> Option<u64> {
        let (given, mac) = token.rsplit_once('.')?;
        let ours = self.signed(&[b"place:", id.to_string().as_bytes(), b":", given.as_bytes(), b":", room.as_bytes()], mac);
        given.rsplit_once('.').filter(|_| ours)?.1.parse().ok()
    }

    /// A new room's code that ends at `ends` (unix seconds).
    pub fn make(&self, ends: u64) -> String {
        let nonce = random_nonce();
        temp::encode(Parts { nonce, ends, mac: self.mac(nonce, ends) })
    }

    fn open_mac(&self, locked: bool, home: u8, id: u64) -> u32 {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.0).expect("any key length");
        m.update(b"backseat-open-v1:");
        m.update(&[locked as u8, home]);
        m.update(&id.to_be_bytes());
        let out = m.finalize().into_bytes();
        u32::from_be_bytes(out[..4].try_into().unwrap()) >> (32 - temp::OPEN_MAC_BITS)
    }

    /// A new room's code for whoever asks (`open`). Unlike `make`, it says nothing of other rooms:
    /// its id is random and long, so that codes neither meet nor can be collected by making rooms.
    /// `locked`: it has a password; `home`: the number of this server.
    pub fn make_open(&self, locked: bool, home: u8) -> String {
        loop {
            let mut b = [0u8; 8];
            getrandom::getrandom(&mut b).expect("the system's random");
            let id = u64::from_be_bytes(b) >> (64 - temp::OPEN_ID_BITS);
            let code = temp::encode_open(Open { locked, home, id, mac: self.open_mac(locked, home, id) });
            if self.check(&code).is_none() {
                return code;
            }
        }
    }

    /// Whether `make_open` gave `room`, and not the owner.
    pub fn check_open(&self, room: &str) -> bool {
        temp::decode_open(room).is_some_and(|o| self.open_mac(o.locked, o.home, o.id) ^ o.mac == 0) && self.check(room).is_none()
    }

    fn open_room_mac(&self, what: &[u8], room: &str) -> Hmac<Sha256> {
        Hmac::<Sha256>::new_from_slice(&self.0).expect("any key length").chain_update(what).chain_update(room)
    }

    /// What only who made `room` gets, and shows to change its password. Nothing is kept of it.
    pub(crate) fn maker_key(&self, room: &str) -> String {
        hex(self.open_room_mac(b"backseat-maker-v1:", room))
    }

    pub(crate) fn is_maker(&self, room: &str, key: &str) -> bool {
        crate::push::unhex(key).is_some_and(|k| self.open_room_mac(b"backseat-maker-v1:", room).verify_slice(&k).is_ok())
    }

    /// What is kept of a room's password.
    pub(crate) fn seal(&self, room: &str, lock: &str) -> String {
        hex(self.open_room_mac(b"backseat-lock-v1:", room).chain_update(b":").chain_update(lock))
    }

    pub(crate) fn sealed(&self, room: &str, lock: &str, kept: &str) -> bool {
        crate::push::unhex(kept).is_some_and(|k| self.open_room_mac(b"backseat-lock-v1:", room).chain_update(b":").chain_update(lock).verify_slice(&k).is_ok())
    }

    /// Names a room to its server's owner without its code.
    pub(crate) fn alias(&self, room: &str) -> String {
        hex(self.open_room_mac(b"backseat-alias-v1:", room))[..32].into()
    }

    /// The room's end time (unix seconds) if `room` is a code signed with this key.
    pub fn check(&self, room: &str) -> Option<u64> {
        let p = temp::decode(room)?;
        // A forged code is refused the same way however close it came.
        let diff = self.mac(p.nonce, p.ends) ^ p.mac;
        (diff == 0).then_some(p.ends)
    }
}

fn hex(m: Hmac<Sha256>) -> String {
    m.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

/// 20 bits from the OS's randomness (a keyed hash seeded by it).
fn random_nonce() -> u32 {
    use std::hash::BuildHasher;
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    (std::collections::hash_map::RandomState::new().hash_one(t) & ((1 << temp::NONCE_BITS) - 1)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_for_anyone_is_not_the_owners() {
        let k = TempKey::new(b"0123456789abcdef-test").unwrap();
        let codes: std::collections::HashSet<String> = (0..5000).map(|i| k.make_open(i % 2 == 1, (i % 32) as u8)).collect();
        assert_eq!(codes.len(), 5000, "with the 20 bits of the owner's codes about 12 would meet");
        // One in 32,768 changed ones passes by chance: four of these 400 never do.
        let mut passed = 0;
        for c in codes.iter().take(100) {
            assert!(k.check_open(c) && k.check(c).is_none(), "{c}");
            assert!(temp::looks_temp(c) && temp::ends(c).is_none(), "a lasting room to every app: {c}");
            let o = temp::decode_open(c).unwrap();
            assert_eq!(temp::encode_open(o), *c);
            passed += k.check_open(&temp::encode_open(Open { id: o.id ^ 1, ..o })) as u32;
            // With the password taken out of the code, or sent to another server.
            passed += k.check_open(&temp::encode_open(Open { locked: !o.locked, ..o })) as u32;
            passed += k.check_open(&temp::encode_open(Open { home: o.home ^ 1, ..o })) as u32;
            passed += TempKey::new(b"another-secret-0123").unwrap().check_open(c) as u32;
        }
        assert!(passed < 4, "{passed}");
        assert_eq!((0..=temp::MAX_HOME).map(|h| temp::decode_open(&k.make_open(true, h)).unwrap().home).collect::<Vec<_>>(), (0..32).collect::<Vec<u8>>());
    }

    /// The signature of `Open` is short: some of the owner's codes fit it by chance.
    #[test]
    fn no_code_of_the_owner_is_taken_for_anyones() {
        let k = TempKey::new(b"0123456789abcdef-test").unwrap();
        let mut fit = 0;
        for nonce in 0..200_000 {
            let c = temp::encode(Parts { nonce, ends: temp::FOREVER, mac: k.mac(nonce, temp::FOREVER) });
            let o = temp::decode_open(&c).unwrap();
            if k.open_mac(o.locked, o.home, o.id) == o.mac {
                fit += 1;
                assert!(!k.check_open(&c), "{c}");
            }
        }
        assert!(fit > 0, "nothing was tried");
    }

    #[test]
    fn signed_code_checks_and_a_changed_one_does_not() {
        let k = TempKey::new(b"0123456789abcdef-test").unwrap();
        let c = k.make(2_000_000_000);
        assert_eq!(c.len(), 20);
        assert_eq!(k.check(&c), Some(2_000_000_000));
        // A later end time with the old signature.
        let p = temp::decode(&c).unwrap();
        let later = temp::encode(Parts { ends: p.ends + 3600, ..p });
        assert_eq!(k.check(&later), None);
        // Another key.
        assert_eq!(TempKey::new(b"another-secret-0123").unwrap().check(&c), None);
        assert!(TempKey::new(b"short").is_none());
    }
}
