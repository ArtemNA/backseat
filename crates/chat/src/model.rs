//! A chat message as it goes over the links and into the store: signed by its author's key,
//! its id taken from its content (so nobody can send another text under an existing id).

use crate::{hex, unhex};
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A text's most bytes (UTF-8).
pub const MAX_TEXT: usize = 16 * 1024;
/// A display name's most characters.
pub const MAX_NAME: usize = 64;
/// Most files on one message.
pub const MAX_FILES: usize = 10;
/// Most link previews on one message, and a preview's picture's most bytes (base64).
pub const MAX_EMBEDS: usize = 2;
pub const MAX_THUMB: usize = 40_000;

/// A link's preview (a video's title and picture), made by the sender when it sent the
/// message: the others never fetch anything from the site.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Embed {
    pub url: String,
    /// "YouTube", or the site's name.
    pub site: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// A small picture (JPEG or PNG, base64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
}

impl Embed {
    /// Sizes only, as in 0.4: what is shown or opened is checked where it is (`web_url`,
    /// `thumb_kind_ok`). Checked here, a 0.4 member's message with a WebP preview did not hold and
    /// was asked for again at every resync (round 2 of the 0.5 review).
    fn in_bounds(&self) -> bool {
        self.url.len() <= 2048 && self.site.chars().count() <= 64 && self.title.chars().count() <= 300 && self.description.chars().count() <= 400 && self.thumb.as_ref().is_none_or(|t| t.len() <= MAX_THUMB)
    }
}

/// A web address (http or https): a preview's link is opened with the system's handler, and
/// any other scheme (file:, \server\share, search-ms:, a program's own) could open or run
/// something else with a click (round 1 of the 0.5 review).
pub fn web_url(u: &str) -> bool {
    let l = u.trim_start().to_ascii_lowercase();
    // No backslash (browsers read it as "/": the host shown would not be the one opened) and no
    // direction marks.
    (l.starts_with("https://") || l.starts_with("http://")) && !u.chars().any(|c| c.is_control() || c.is_whitespace() || c == '\\' || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

/// A preview's picture (base64) is a PNG or a JPEG, as `Embed::thumb` says: an animated GIF or
/// WebP of thousands of frames fits in 40 KB and fills the memory when drawn (round 1).
pub fn thumb_kind_ok(b64: &str) -> bool {
    b64.starts_with("iVBORw0KGgo") || b64.starts_with("/9j/")
}

/// A file attached to a message: only where to get it. The bytes stay with its owner (and
/// whoever downloaded it) and go peer to peer on request; never into the message store.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub file_id: String,
    pub sha256: String,
    pub name: String,
    pub size: u64,
    pub mime: String,
    /// The owner's key (hex).
    pub owner: String,
    /// A small preview (an image's thumbnail, base64), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
}

/// Which file: its id and its owner's key. The id alone does not say it: whoever sends a message
/// chooses the ids in it, and another member may choose the same one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileKey {
    pub id: String,
    pub owner: String,
}

impl FileKey {
    /// The start of its id, for the log.
    pub fn short(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }
}

impl std::fmt::Display for FileKey {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}:{}", self.id, self.owner)
    }
}

impl FileRef {
    pub fn key(&self) -> FileKey {
        FileKey { id: self.file_id.clone(), owner: self.owner.clone() }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// 32 hex digits from the signed content's hash.
    pub id: String,
    /// "room:<code>" or "dm:<key>:<key>" (`room_conv`, `dm_conv`).
    pub conv: String,
    /// The author's public key (64 hex digits): who they are, for good.
    pub author: String,
    /// The author's name when they wrote it.
    pub name: String,
    /// Milliseconds since 1970, UTC, by the author's clock.
    pub ts: i64,
    /// Random, so two equal texts at the same moment are two messages.
    pub nonce: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<FileRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub embeds: Vec<Embed>,
    /// The author's ed25519 signature over the content (base64).
    pub sig: String,
}

/// What is signed: every field but the id and the signature, in this order.
#[derive(Serialize)]
struct Body<'a> {
    conv: &'a str,
    author: &'a str,
    name: &'a str,
    ts: i64,
    nonce: &'a str,
    text: &'a str,
    reply_to: &'a Option<String>,
    files: &'a [FileRef],
    embeds: &'a [Embed],
}

const SIGN_CONTEXT: &[u8] = b"backseat-chat-msg-v1\n";

impl Message {
    fn body(&self) -> Vec<u8> {
        let b = Body { conv: &self.conv, author: &self.author, name: &self.name, ts: self.ts, nonce: &self.nonce, text: &self.text, reply_to: &self.reply_to, files: &self.files, embeds: &self.embeds };
        let mut v = SIGN_CONTEXT.to_vec();
        v.extend(serde_json::to_vec(&b).unwrap_or_default());
        v
    }

    fn id_of(body: &[u8]) -> String {
        hex(&Sha256::digest(body)[..16])
    }

    /// Checks the message is what its author signed, its id matches, and its fields are in
    /// bounds. Says what is wrong otherwise.
    pub fn verify(&self) -> Result<(), &'static str> {
        if self.text.len() > MAX_TEXT || self.name.chars().count() > MAX_NAME || self.files.len() > MAX_FILES || self.nonce.len() > 64 || self.embeds.len() > MAX_EMBEDS || !self.embeds.iter().all(Embed::in_bounds) {
            return Err("too big");
        }
        // A file's owner is who shares it (nobody passes another's files off as theirs).
        if self.files.iter().any(|f| f.owner != self.author || f.file_id.len() != 32 || !f.file_id.bytes().all(|b| b.is_ascii_hexdigit()) || f.size > (1 << 50)) {
            return Err("bad file");
        }
        let body = self.body();
        if Self::id_of(&body) != self.id {
            return Err("id does not match");
        }
        let key: [u8; 32] = unhex(&self.author).and_then(|k| k.try_into().ok()).ok_or("bad author key")?;
        let key = VerifyingKey::from_bytes(&key).map_err(|_| "bad author key")?;
        let sig: [u8; 64] = base64::engine::general_purpose::STANDARD.decode(&self.sig).ok().and_then(|s| s.try_into().ok()).ok_or("bad signature")?;
        key.verify_strict(&body, &ed25519_dalek::Signature::from_bytes(&sig)).map_err(|_| "bad signature")
    }

    /// The UTC day number (days since 1970) the message falls on.
    pub fn day(&self) -> i64 {
        self.ts.div_euclid(crate::DAY_MS)
    }
}

/// "room:<code>": a room's shared chat.
pub fn room_conv(code: &str) -> String {
    format!("room:{code}")
}

/// "dm:<a>:<b>": the private chat of two keys, the same for both (lower key first).
pub fn dm_conv(a: &str, b: &str) -> String {
    if a < b {
        format!("dm:{a}:{b}")
    } else {
        format!("dm:{b}:{a}")
    }
}

/// "pair:<sha256 of both keys>": the two installs, the same for both and every time (lower
/// key first), whichever server or connection brought them together. What a direct
/// connection's own settings (files allowed and the like) are kept under.
pub fn pair_id(a: &str, b: &str) -> String {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    let mut h = Sha256::new();
    h.update(lo.as_bytes());
    h.update(b":");
    h.update(hi.as_bytes());
    format!("pair:{}", hex(&h.finalize()))
}

/// The two keys of a private chat.
pub fn dm_keys(conv: &str) -> Option<(&str, &str)> {
    let rest = conv.strip_prefix("dm:")?;
    let (a, b) = rest.split_once(':')?;
    (a.len() == 64 && b.len() == 64).then_some((a, b))
}

/// 16 random hex digits.
pub fn random_id() -> String {
    random_hex(8)
}

pub(crate) fn random_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b).expect("system random");
    hex(&b)
}

/// This install's chat key: who its user is to the others. Kept in a file of its own, never
/// sent or logged (only its public half is).
#[derive(Clone)]
pub struct Identity {
    key: SigningKey,
    /// The post-quantum second key (0.5, ML-DSA-65), kept beside this one (`pq_path`) and bound
    /// to it by its signature (`pq_binding`). None: none yet (a key from a profile without one).
    #[cfg(pq)]
    pq: Option<std::sync::Arc<crate::pq::SignKey>>,
}

/// What the Ed25519 key signs to bind its ML-DSA key: this, then the ML-DSA public key.
pub const PQ_BIND_CONTEXT: &[u8] = b"backseat pq key v1\n";

/// Where the ML-DSA key of the key in `path` is kept: beside it, `<name>.pq` (hex).
pub fn pq_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".pq");
    path.with_file_name(name)
}

/// Whether `binding` is `key`'s (Ed25519, hex) signature binding `pq_public` to it.
pub fn verify_pq_binding(key: &str, pq_public: &[u8], binding: &str) -> bool {
    let mut data = PQ_BIND_CONTEXT.to_vec();
    data.extend_from_slice(pq_public);
    verify_sig(key, &data, binding)
}

impl Identity {
    pub fn generate() -> Self {
        let mut b = [0u8; 32];
        getrandom::getrandom(&mut b).expect("system random");
        Self::from_key(SigningKey::from_bytes(&b))
    }

    fn from_key(key: SigningKey) -> Self {
        Self {
            key,
            #[cfg(pq)]
            pq: None,
        }
    }

    /// The key in `path` (64 hex digits), made and saved there the first time; its ML-DSA key
    /// beside it (`pq_path`) too, made the first time it is missing (a key from before 0.5).
    pub fn load_or_create(path: &std::path::Path) -> std::io::Result<Self> {
        let mut id = None;
        // One that is there but cannot be read (locked by another program) is an error, and one
        // that is no key (damaged) is put aside: a new one was written over either, and who we
        // are to everyone was gone with it.
        match std::fs::read(path) {
            Ok(b) => match std::str::from_utf8(&b).ok().and_then(|s| unhex(s.trim())).and_then(|b| <[u8; 32]>::try_from(b).ok()) {
                Some(b) => id = Some(Self::from_key(SigningKey::from_bytes(&b))),
                None if b.is_empty() => {}
                None => {
                    let aside = path.with_extension("key.damaged");
                    eprintln!("chat: {} is no key; kept as {}, a new one is made", path.display(), aside.display());
                    std::fs::rename(path, aside)?;
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let id = match id {
            Some(id) => id,
            None => {
                let id = Self::generate();
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(path, hex(&id.key.to_bytes()))?;
                id
            }
        };
        #[cfg(pq)]
        // Without the layer when its key cannot be had (a locked file, an old libcrypto): the
        // chat goes on (round 2 of the 0.5 review: the whole chat was off).
        let id = match id.clone().with_pq_from(&pq_path(path)) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("chat: no post-quantum key ({e}); the chat goes on without the layer");
                id
            }
        };
        Ok(id)
    }

    /// The ML-DSA key in `p` (hex), made and saved there when missing or unreadable.
    #[cfg(pq)]
    pub fn with_pq_from(mut self, p: &std::path::Path) -> std::io::Result<Self> {
        let io = |e: String| std::io::Error::other(e);
        let kept = std::fs::read_to_string(p).ok().and_then(|s| unhex(s.trim())).and_then(|b| crate::pq::SignKey::from_bytes(&b).ok());
        let k = match kept {
            Some(k) => k,
            None => {
                // One there that does not read is kept aside, never written over (round 1 of
                // the 0.5 review): its owner may still want it back.
                if p.exists() {
                    let stamp = crate::time::SystemTime::now().duration_since(crate::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    let aside = p.with_extension(format!("pq.unreadable-{stamp}"));
                    eprintln!("chat: the post-quantum key file does not read; kept aside, a new one made");
                    std::fs::copy(p, &aside)?;
                }
                let k = crate::pq::SignKey::generate().map_err(io)?;
                let tmp = p.with_extension("pq.tmp");
                std::fs::write(&tmp, hex(&k.to_bytes().map_err(io)?))?;
                std::fs::rename(&tmp, p)?;
                k
            }
        };
        self.pq = Some(std::sync::Arc::new(k));
        Ok(self)
    }

    /// Whether `s` is an ML-DSA key as kept in its file (hex; where the layer is built, one that
    /// loads): an import takes no other (round 1 of the 0.5 review).
    pub fn pq_key_ok(s: &str) -> bool {
        let Some(b) = unhex(s.trim()) else { return false };
        #[cfg(pq)]
        return crate::pq::SignKey::from_bytes(&b).is_ok();
        #[cfg(not(pq))]
        !b.is_empty()
    }

    /// A key as kept in its file (64 hex digits), if it is one (no ML-DSA key: `with_pq_from`).
    pub fn from_secret_hex(s: &str) -> Option<Self> {
        let b = <[u8; 32]>::try_from(unhex(s.trim())?).ok()?;
        Some(Self::from_key(SigningKey::from_bytes(&b)))
    }

    /// This key with its ML-DSA key as kept in its file (hex); None: that is no key.
    #[cfg(pq)]
    pub fn with_pq_hex(mut self, s: &str) -> Option<Self> {
        self.pq = Some(std::sync::Arc::new(crate::pq::SignKey::from_bytes(&unhex(s.trim())?).ok()?));
        Some(self)
    }

    /// Without its ML-DSA key.
    #[cfg(all(test, pq))]
    pub(crate) fn without_pq(mut self) -> Self {
        self.pq = None;
        self
    }

    /// The ML-DSA public key, when there is one.
    pub fn pq_public(&self) -> Option<Vec<u8>> {
        #[cfg(pq)]
        return self.pq.as_ref().and_then(|k| k.public().ok());
        #[cfg(not(pq))]
        None
    }

    /// The Ed25519 signature binding the ML-DSA public key to this key (`verify_pq_binding`).
    pub fn pq_binding(&self) -> Option<String> {
        let p = self.pq_public()?;
        let mut data = PQ_BIND_CONTEXT.to_vec();
        data.extend_from_slice(&p);
        Some(self.sign(&data))
    }

    /// An ML-DSA signature over `data`, when there is a key.
    pub fn pq_sign(&self, data: &[u8]) -> Option<Vec<u8>> {
        #[cfg(pq)]
        return self.pq.as_ref().and_then(|k| k.sign(data).ok());
        #[cfg(not(pq))]
        {
            let _ = data;
            None
        }
    }

    /// The public key, hex.
    pub fn public(&self) -> String {
        hex(self.key.verifying_key().as_bytes())
    }

    pub fn sign(&self, data: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.key.sign(data).to_bytes())
    }

    /// A new signed message with link previews.
    pub fn write_with(&self, conv: &str, name: &str, ts: i64, text: &str, reply_to: Option<String>, embeds: Vec<Embed>) -> Message {
        let mut m = self.write(conv, name, ts, text, reply_to, vec![]);
        m.embeds = embeds;
        let body = m.body();
        m.id = Message::id_of(&body);
        m.sig = self.sign(&body);
        m
    }

    /// `m` with files, signed again.
    pub fn write_files(&self, mut m: Message, files: Vec<FileRef>) -> Message {
        m.files = files;
        let body = m.body();
        m.id = Message::id_of(&body);
        m.sig = self.sign(&body);
        m
    }

    /// A new signed message.
    pub fn write(&self, conv: &str, name: &str, ts: i64, text: &str, reply_to: Option<String>, files: Vec<FileRef>) -> Message {
        let mut m = Message { id: String::new(), conv: conv.into(), author: self.public(), name: name.chars().take(MAX_NAME).collect(), ts, nonce: random_hex(8), text: text.into(), reply_to, files, embeds: vec![], sig: String::new() };
        let body = m.body();
        m.id = Message::id_of(&body);
        m.sig = self.sign(&body);
        m
    }
}

/// Checks `sig` (base64) is `key`'s (hex) signature over `data`.
pub fn verify_sig(key: &str, data: &[u8], sig: &str) -> bool {
    let Some(key) = unhex(key).and_then(|k| <[u8; 32]>::try_from(k).ok()).and_then(|k| VerifyingKey::from_bytes(&k).ok()) else { return false };
    let Some(sig) = base64::engine::general_purpose::STANDARD.decode(sig).ok().and_then(|s| <[u8; 64]>::try_from(s).ok()) else { return false };
    key.verify_strict(data, &ed25519_dalek::Signature::from_bytes(&sig)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A preview's link is opened only when it is a web address and its picture shown only when
    /// it is a PNG or JPEG (round 1 of the 0.5 review: a link to \server\share or search-ms:
    /// was opened with the system's handler on a click; an animated picture filled the memory).
    /// The message itself still holds (a 0.4 member's with a WebP preview, round 2).
    #[test]
    fn previews_web_only() {
        let me = Identity::generate();
        let e = |url: &str, thumb: Option<&str>| Embed { url: url.into(), site: "YouTube".into(), title: "clip".into(), description: String::new(), thumb: thumb.map(String::from) };
        assert!(web_url("https://www.youtube.com/watch?v=x") && web_url("http://example.com/a"));
        for bad in [r"\203.0.113.5\s\clip.exe", "file:///C:/Windows/System32/calc.exe", r"search-ms:query=x&crumb=location:\a\b", "steam://run/1", "https://a.b/ c", r"https://evil.example\@youtube.com/watch", "https://a.b/\u{202E}gpj"] {
            assert!(!web_url(bad), "{bad}");
        }
        assert!(thumb_kind_ok("/9j/4AAQ") && thumb_kind_ok("iVBORw0KGgoAAA"));
        assert!(!thumb_kind_ok("R0lGODlh") && !thumb_kind_ok("UklGRg"), "GIF, WebP");
        assert!(me.write_with("room:r", "A", 1, "x", None, vec![e("https://a.b/", Some("UklGRg"))]).verify().is_ok(), "a 0.4 message with a WebP preview holds");
    }

    /// A damaged key file is kept aside, never written over; one that cannot be read is an error.
    #[test]
    fn a_key_that_cannot_be_read_is_kept() {
        let dir = crate::test_folder::Folder::new("key");
        let p = dir.join("chat.key");
        std::fs::write(&p, "not a key").unwrap();
        let a = Identity::load_or_create(&p).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("chat.key.damaged")).unwrap(), "not a key");
        assert_eq!(Identity::load_or_create(&p).unwrap().public(), a.public());
        // A folder in its place stands for a file that cannot be read.
        let d = dir.join("locked").join("chat.key");
        std::fs::create_dir_all(&d).unwrap();
        assert!(Identity::load_or_create(&d).is_err());
        assert!(d.is_dir());
    }

    /// The ML-DSA key is made beside the key file once and read back the same; its binding holds
    /// for this key only.
    #[cfg(pq)]
    #[test]
    fn pq_key_kept_and_bound() {
        let dir = crate::test_folder::Folder::new("pq");
        let p = dir.join("chat.key");
        let a = Identity::load_or_create(&p).unwrap();
        let pa = a.pq_public().expect("a pq key");
        assert!(pq_path(&p).is_file(), "kept beside chat.key");
        let again = Identity::load_or_create(&p).unwrap();
        assert_eq!(again.pq_public().unwrap(), pa, "the same key after a restart");
        assert_eq!(again.public(), a.public());
        let b = a.pq_binding().unwrap();
        assert!(verify_pq_binding(&a.public(), &pa, &b));
        let other = Identity::generate();
        assert!(!verify_pq_binding(&other.public(), &pa, &b), "another member's key");
        let mut wrong = pa.clone();
        wrong[0] ^= 1;
        assert!(!verify_pq_binding(&a.public(), &wrong, &b), "another pq key");
        let sig = a.pq_sign(b"transcript").unwrap();
        assert!(crate::pq::verify(&pa, b"transcript", &sig));
    }

    #[test]
    fn signed_message_verifies_and_tampering_does_not() {
        let id = Identity::generate();
        let m = id.write("room:abc", "Ann", 1_000, "hello", None, vec![]);
        assert_eq!(m.verify(), Ok(()));
        let mut t = m.clone();
        t.text = "hell0".into();
        assert!(t.verify().is_err(), "changed text");
        let mut t = m.clone();
        t.conv = "room:other".into();
        assert!(t.verify().is_err(), "moved to another chat");
        // Someone else signs the changed text under the old id: the id no longer matches.
        let other = Identity::generate();
        let mut t = other.write("room:abc", "Ann", 1_000, "evil", None, vec![]);
        t.id = m.id.clone();
        assert_eq!(t.verify(), Err("id does not match"));
        // Claiming to be Ann's key with another key's signature.
        let mut t = m.clone();
        t.sig = other.sign(&m.body());
        assert_eq!(t.verify(), Err("bad signature"));
    }

    #[test]
    fn file_ids_are_hex() {
        let id = Identity::generate();
        let f = |file_id: &str| FileRef { file_id: file_id.into(), sha256: "0".repeat(64), name: "a.png".into(), size: 1, mime: "image/png".into(), owner: id.public(), thumb: None };
        assert_eq!(id.write("room:abc", "Ann", 1, "", None, vec![f(&"ab".repeat(16))]).verify(), Ok(()));
        // 32 bytes, but a letter of two bytes where a cut at 8 falls (it took the app down, and
        // its bytes went into a file's path).
        let bad = format!("abcdefg\u{44f}{}", "0".repeat(23));
        assert_eq!(bad.len(), 32);
        assert_eq!(id.write("room:abc", "Ann", 1, "", None, vec![f(&bad)]).verify(), Err("bad file"));
        assert_eq!(id.write("room:abc", "Ann", 1, "", None, vec![f(&format!("../../{}", "0".repeat(26)))]).verify(), Err("bad file"));
    }

    #[test]
    fn pair_id_is_the_same_both_ways_and_apart_for_other_pairs() {
        let (a, b, c) = (Identity::generate().public(), Identity::generate().public(), Identity::generate().public());
        assert_eq!(pair_id(&a, &b), pair_id(&b, &a));
        assert_ne!(pair_id(&a, &b), pair_id(&a, &c));
        assert!(pair_id(&a, &b).starts_with("pair:") && pair_id(&a, &b).len() == 5 + 64);
        // Fixed for given keys: the same id on any later run.
        assert_eq!(pair_id(&"1".repeat(64), &"0".repeat(64)), pair_id(&"0".repeat(64), &"1".repeat(64)));
    }

    #[test]
    fn dm_conv_is_the_same_both_ways() {
        let (a, b) = (Identity::generate().public(), Identity::generate().public());
        assert_eq!(dm_conv(&a, &b), dm_conv(&b, &a));
        let c = dm_conv(&a, &b);
        let (x, y) = dm_keys(&c).unwrap();
        assert!([x, y].contains(&a.as_str()) && [x, y].contains(&b.as_str()));
        assert!(dm_keys("room:x").is_none());
    }

    #[test]
    fn identity_is_kept() {
        let dir = crate::test_folder::Folder::new("id");
        let p = dir.join("key");
        let a = Identity::load_or_create(&p).unwrap().public();
        let b = Identity::load_or_create(&p).unwrap().public();
        assert_eq!(a, b);
    }
}
