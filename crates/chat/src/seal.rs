//! The post-quantum layer on a chat link (0.5, the user's call 2026-12-10: "Б" - the handshake
//! signed with ML-DSA, the link's content sealed with a key from X25519 + ML-KEM-768).
//!
//! Handshake (both sides at once, as the hello and proof already are): each hello carries one-time
//! X25519 and ML-KEM public keys, the sender's ML-DSA public key and its Ed25519 signature binding
//! it (`PqHello`); each proof carries an ML-KEM encapsulation to the other's one-time key and an
//! ML-DSA signature over everything both sent (`PqProof`, `transcript`). With both proofs good,
//! the link's keys come from the X25519 secret and both ML-KEM secrets (`derive`): breaking
//! either kind alone gives nothing. From then on every frame but the hello and proof goes sealed
//! (AES-256-GCM): text frames as `Frame::Sealed` parts (base64 would grow a 60 KB frame past a
//! data channel message's 64 KB), file pieces in place. A member without the layer (0.4, macOS)
//! sends no `PqHello` and the link goes on as before.
//!
//! Against what: a recording kept now and a quantum computer later ("harvest now, decrypt later").
//! Each way's sealed frames and file pieces carry a counter that only grows: one taken again or
//! out of order does not open (a link passed on by someone in between could replay them).

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub type PeerId = u64;

/// A sealed text frame's part: at most this many base64 characters (well under a data channel
/// message's 64 KB with the frame around it).
pub const PART: usize = 40_000;
/// The most a sealed text frame may grow to while its parts come (twice the biggest frame).
const MAX_SEALED: usize = 2 * (crate::engine::MAX_FRAME + 4096) + 64;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

pub(crate) fn b64(b: &[u8]) -> String {
    B64.encode(b)
}

pub(crate) fn unb64(s: &str) -> Option<Vec<u8>> {
    B64.decode(s).ok()
}

/// What a hello carries for the layer (base64 each).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PqHello {
    /// One-time X25519 public key.
    pub x: String,
    /// One-time ML-KEM-768 public key.
    pub kem: String,
    /// The sender's ML-DSA-65 public key.
    pub id: String,
    /// The sender's Ed25519 signature binding `id` to its key (`model::verify_pq_binding`).
    pub bind: String,
}

impl PqHello {
    /// Its parts as bytes, if each is base64 of the right size.
    pub fn bytes(&self) -> Option<(Vec<u8>, Vec<u8>, Vec<u8>)> {
        let (x, kem, id) = (unb64(&self.x)?, unb64(&self.kem)?, unb64(&self.id)?);
        (x.len() == 32 && kem.len() == 1184 && id.len() == 1952).then_some((x, kem, id))
    }
    /// Its parts in one run (what the transcript and the salt take).
    fn canon(&self) -> Vec<u8> {
        let (x, kem, id) = self.bytes().unwrap_or_default();
        [x, kem, id].concat()
    }
}

/// What a proof carries for the layer (base64 each).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PqProof {
    /// An ML-KEM encapsulation to the other's one-time key.
    pub ct: String,
    /// The sender's ML-DSA signature over `transcript`.
    pub sig: String,
}

/// What the proof's sender signs: both keys, both hellos' layer parts, its encapsulation and the
/// receiver's nonce (as the Ed25519 proof signs it), in that order.
pub fn transcript(sender_key: &str, receiver_key: &str, sender: &PqHello, receiver: &PqHello, ct: &[u8], receiver_nonce: &str) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(b"backseat pq link v1\n");
    h.update(sender_key.as_bytes());
    h.update(b"\n");
    h.update(receiver_key.as_bytes());
    h.update(b"\n");
    h.update(Sha256::digest(sender.canon()));
    h.update(Sha256::digest(receiver.canon()));
    h.update(Sha256::digest(ct));
    h.update(receiver_nonce.as_bytes());
    h.finalize().to_vec()
}

/// One link's keys: text and file pieces, each way.
#[derive(Clone)]
pub struct LinkKeys {
    text_out: [u8; 32],
    text_in: [u8; 32],
    data_out: [u8; 32],
    data_in: [u8; 32],
}

/// The link's keys from its secrets. `lo`/`hi`: the two members' Ed25519 keys (hex) in order,
/// with each one's hello and the ML-KEM secret of the encapsulation *it* made; `me_lo`: whether
/// we are `lo` (our way out is lo to hi).
pub fn derive(x25519: &[u8], lo_ss: &[u8], hi_ss: &[u8], lo: &PqHello, hi: &PqHello, me_lo: bool) -> LinkKeys {
    let salt = Sha256::digest([lo.canon(), hi.canon()].concat());
    let ikm = [x25519, lo_ss, hi_ss].concat();
    let k = |label: &str| crate::pq::hkdf(&salt, &ikm, label.as_bytes());
    let (t_lh, t_hl, d_lh, d_hl) = (k("backseat text lo>hi"), k("backseat text hi>lo"), k("backseat data lo>hi"), k("backseat data hi>lo"));
    if me_lo {
        LinkKeys { text_out: t_lh, text_in: t_hl, data_out: d_lh, data_in: d_hl }
    } else {
        LinkKeys { text_out: t_hl, text_in: t_lh, data_out: d_hl, data_in: d_lh }
    }
}

#[derive(Default)]
struct State {
    keys: Option<LinkKeys>,
    /// Sealed text parts come so far (base64), and how many there are.
    parts: String,
    /// Nonces used out (text and data share the counter; the first byte tells them apart).
    count: u64,
    /// The counters opened from them, of text frames and of file pieces.
    in_text: Seen,
    in_data: Seen,
}

/// Counters opened from one side (an anti-replay window, as IPsec's): one opens only once,
/// and only within `WINDOW` of the highest (file pieces of two uploads may cross on the way:
/// each takes its counter before it is sent).
#[derive(Default)]
struct Seen {
    top: u64,
    got: std::collections::HashSet<u64>,
}

const WINDOW: u64 = 4096;

impl Seen {
    /// Takes `n` if it is new; false: seen already, or too far behind.
    fn take(&mut self, n: u64) -> bool {
        if std::env::var_os("STREAMER_DEBUG_SEAL_REPLAY").is_some() {
            return true;
        }
        if n == 0 || (self.top >= WINDOW && n <= self.top - WINDOW) || self.got.contains(&n) {
            return false;
        }
        self.got.insert(n);
        if n > self.top {
            self.top = n;
            let low = self.top.saturating_sub(WINDOW);
            if self.got.len() as u64 > WINDOW {
                self.got.retain(|&c| c > low);
            }
        }
        true
    }
}

/// A nonce's kind and counter.
fn counter(nn: &[u8], kind: u8) -> Option<u64> {
    (nn.len() == crate::pq::NONCE && nn[0] == kind).then(|| u64::from_be_bytes(nn[4..12].try_into().unwrap_or_default()))
}

/// The layer's state of every link.
#[derive(Default)]
pub struct Seal {
    links: Mutex<HashMap<PeerId, State>>,
}

fn nonce(kind: u8, n: u64) -> [u8; crate::pq::NONCE] {
    let mut v = [0u8; crate::pq::NONCE];
    v[0] = kind;
    v[4..].copy_from_slice(&n.to_be_bytes());
    v
}

impl Seal {
    /// From now on the link with `peer` is sealed with `keys`.
    pub fn set(&self, peer: PeerId, keys: LinkKeys) {
        let mut l = self.links.lock().unwrap();
        l.insert(peer, State { keys: Some(keys), ..Default::default() });
    }

    /// The link with `peer` is not sealed (made anew, closed).
    pub fn clear(&self, peer: PeerId) {
        self.links.lock().unwrap().remove(&peer);
    }

    pub fn sealed(&self, peer: PeerId) -> bool {
        self.links.lock().unwrap().get(&peer).is_some_and(|s| s.keys.is_some())
    }

    /// The frames to send for `text`: it as it is when the link is not sealed, else its sealed
    /// parts (`Frame::Sealed`, as JSON).
    pub fn seal_text(&self, peer: PeerId, text: &str) -> Vec<String> {
        let (key, n) = {
            let mut l = self.links.lock().unwrap();
            let Some(s) = l.get_mut(&peer).filter(|s| s.keys.is_some()) else { return vec![text.to_string()] };
            s.count += 1;
            (s.keys.as_ref().unwrap().text_out, s.count)
        };
        let nn = nonce(0, n);
        let ct = match crate::pq::seal(&key, &nn, text.as_bytes()) {
            Ok(ct) => ct,
            Err(e) => {
                eprintln!("chat: a frame to {peer} not sealed, not sent: {e}");
                return vec![];
            }
        };
        let all = b64(&[&nn[..], &ct].concat());
        let chunks: Vec<&str> = all.as_bytes().chunks(PART).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
        let of = chunks.len();
        chunks.iter().enumerate().map(|(i, b)| serde_json::json!({ "k": "sealed", "i": i, "of": of, "b": b }).to_string()).collect()
    }

    /// A sealed text frame's part from `peer`: the frame once its last part came and it opens,
    /// else None (more to come, or it did not open: dropped).
    pub fn open_text(&self, peer: PeerId, i: usize, of: usize, b: &str) -> Option<String> {
        let mut l = self.links.lock().unwrap();
        let s = l.get_mut(&peer)?;
        let key = s.keys.as_ref()?.text_in;
        if i == 0 {
            s.parts.clear();
        }
        if s.parts.len() + b.len() > MAX_SEALED || i >= of {
            s.parts.clear();
            return None;
        }
        s.parts.push_str(b);
        if i + 1 < of {
            return None;
        }
        let all = unb64(&std::mem::take(&mut s.parts))?;
        drop(l);
        if all.len() < crate::pq::NONCE {
            return None;
        }
        let (nn, ct) = all.split_at(crate::pq::NONCE);
        let n = counter(nn, 0)?;
        let plain = crate::pq::open(&key, nn.try_into().ok()?, ct).ok()?;
        // Each counter once (STREAMER_DEBUG_SEAL_REPLAY: any, as before).
        let mut l = self.links.lock().unwrap();
        let s = l.get_mut(&peer)?;
        if !s.in_text.take(n) {
            eprintln!("chat: a sealed frame from {peer} came again; dropped");
            return None;
        }
        String::from_utf8(plain).ok()
    }

    /// A file piece to send: as it is when the link is not sealed, else sealed (nonce first).
    pub fn seal_data(&self, peer: PeerId, data: Vec<u8>) -> Vec<u8> {
        let (key, n) = {
            let mut l = self.links.lock().unwrap();
            let Some(s) = l.get_mut(&peer).filter(|s| s.keys.is_some()) else { return data };
            s.count += 1;
            (s.keys.as_ref().unwrap().data_out, s.count)
        };
        let nn = nonce(1, n);
        match crate::pq::seal(&key, &nn, &data) {
            Ok(ct) => [&nn[..], &ct].concat(),
            Err(e) => {
                eprintln!("chat: a file piece to {peer} not sealed: {e}");
                vec![]
            }
        }
    }

    /// A file piece from `peer`: as it came when the link is not sealed, else opened (None: it
    /// did not open, dropped).
    pub fn open_data(&self, peer: PeerId, data: &[u8]) -> Option<Vec<u8>> {
        let key = match self.links.lock().unwrap().get(&peer).and_then(|s| s.keys.as_ref()) {
            Some(k) => k.data_in,
            None => return Some(data.to_vec()),
        };
        if data.len() < crate::pq::NONCE {
            return None;
        }
        let (nn, ct) = data.split_at(crate::pq::NONCE);
        let n = counter(nn, 1)?;
        let plain = crate::pq::open(&key, nn.try_into().ok()?, ct).ok()?;
        let mut l = self.links.lock().unwrap();
        let s = l.get_mut(&peer)?;
        s.in_data.take(n).then_some(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> (crate::pq::Ephemeral, PqHello) {
        let e = crate::pq::Ephemeral::generate().unwrap();
        let (x, kem) = e.publics().unwrap();
        let id = crate::pq::SignKey::generate().unwrap().public().unwrap();
        (e, PqHello { x: b64(&x), kem: b64(&kem), id: b64(&id), bind: String::new() })
    }

    /// Two ends with keys derived from the same handshake: what one seals the other opens
    /// (a big frame in several parts, a file piece); anything else is refused.
    #[test]
    fn two_ends_agree_and_seal() {
        let ((ea, ha), (eb, hb)) = (hello(), hello());
        let (xa, xb) = (ea.agree(&unb64(&hb.x).unwrap()).unwrap(), eb.agree(&unb64(&ha.x).unwrap()).unwrap());
        // a is lo: its encapsulation goes to b's key; b's to a's.
        let (ct_a, ss_a) = crate::pq::encapsulate(&unb64(&hb.kem).unwrap()).unwrap();
        let (ct_b, ss_b) = crate::pq::encapsulate(&unb64(&ha.kem).unwrap()).unwrap();
        let (ss_a_at_b, ss_b_at_a) = (eb.decapsulate(&ct_a).unwrap(), ea.decapsulate(&ct_b).unwrap());
        let ka = derive(&xa, &ss_a, &ss_b_at_a, &ha, &hb, true);
        let kb = derive(&xb, &ss_a_at_b, &ss_b, &ha, &hb, false);
        let (sa, sb) = (Seal::default(), Seal::default());
        sa.set(2, ka);
        sb.set(1, kb);
        let big: String = std::iter::repeat("x").take(crate::engine::MAX_FRAME).collect();
        let parts = sa.seal_text(2, &big);
        assert!(parts.len() > 1 && parts.iter().all(|p| p.len() < 64 * 1024), "parts under a message's 64 KB");
        let mut got = None;
        for p in &parts {
            let v: serde_json::Value = serde_json::from_str(p).unwrap();
            got = sb.open_text(1, v["i"].as_u64().unwrap() as usize, v["of"].as_u64().unwrap() as usize, v["b"].as_str().unwrap());
        }
        assert_eq!(got.as_deref(), Some(big.as_str()));
        let piece = sa.seal_data(2, vec![9u8; 32 * 1024 + 16]);
        assert_eq!(sb.open_data(1, &piece).unwrap(), vec![9u8; 32 * 1024 + 16]);
        // Each counter opens once: a piece or a frame taken again does not (a link passed on
        // by someone in between could replay them); pieces crossing on the way still open.
        assert!(sb.open_data(1, &piece).is_none(), "a piece again");
        let (p2, p3) = (sa.seal_data(2, b"two".to_vec()), sa.seal_data(2, b"three".to_vec()));
        assert_eq!(sb.open_data(1, &p3).unwrap(), b"three");
        assert_eq!(sb.open_data(1, &p2).unwrap(), b"two", "crossed on the way");
        let small = sa.seal_text(2, "{\"k\":\"ack\",\"id\":\"x\"}");
        let v: serde_json::Value = serde_json::from_str(&small[0]).unwrap();
        let b = v["b"].as_str().unwrap();
        assert!(sb.open_text(1, 0, 1, b).is_some());
        assert!(sb.open_text(1, 0, 1, b).is_none(), "a frame again");
        // The way back has its own key.
        let back = sb.seal_data(1, b"back".to_vec());
        assert!(sb.open_data(1, &back).is_none(), "our own key is not the way in");
        assert_eq!(sa.open_data(2, &back).unwrap(), b"back");
        // A changed piece, and a link without keys (as it came).
        let mut t = piece.clone();
        t[40] ^= 1;
        assert!(sb.open_data(1, &t).is_none());
        assert_eq!(sb.open_data(7, b"plain").unwrap(), b"plain");
        assert_eq!(sa.seal_text(7, "plain"), vec!["plain".to_string()]);
    }

    /// The transcript covers who signs, for whom, what each sent and the receiver's nonce.
    #[test]
    fn transcript_changes_with_any_part() {
        let ((_, ha), (_, hb)) = (hello(), hello());
        let t = transcript("aa", "bb", &ha, &hb, b"ct", "n1");
        assert_ne!(t, transcript("bb", "aa", &ha, &hb, b"ct", "n1"));
        assert_ne!(t, transcript("aa", "bb", &hb, &ha, b"ct", "n1"));
        assert_ne!(t, transcript("aa", "bb", &ha, &hb, b"cT", "n1"));
        assert_ne!(t, transcript("aa", "bb", &ha, &hb, b"ct", "n2"));
    }
}
