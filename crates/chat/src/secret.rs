//! A room's secret and two people's security code: what lets members know each other without
//! taking the server's word for it.
//!
//! The secret is made by whoever makes the room and travels inside the invite link, in the part
//! after "#" that browsers never send anywhere. A member shows that they know it with their link
//! proof (`tag`), bound to that one link; the secret itself goes only to members let in.

use crate::model::Identity;
use crate::store::{ChatStore, Source};
use sha2::{Digest, Sha256, Sha512};

/// Crockford's base32, as the room codes.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// 26 signs of 5 bits: 130 bits.
pub const SECRET_LEN: usize = 26;
/// How many secrets one room keeps: two members may each make one before they meet.
pub const MAX_SECRETS: usize = 8;

/// A new room's secret.
pub fn new_secret() -> String {
    let mut b = [0u8; SECRET_LEN];
    getrandom::getrandom(&mut b).expect("the system's random");
    b.iter().map(|x| ALPHABET[(x & 31) as usize] as char).collect()
}

/// `text` as a secret, or None: any case, with the signs people mix up read as Crockford says.
pub fn parse_secret(text: &str) -> Option<String> {
    // (Nothing longer is looked through: it may come from anyone.)
    if text.len() > 64 {
        return None;
    }
    let s: String = text
        .chars()
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (s.len() == SECRET_LEN && s.bytes().all(|b| ALPHABET.contains(&b))).then_some(s)
}

/// The secrets of the chat `room` in `store`, a new one made if it has none.
pub fn or_new(store: &mut dyn ChatStore, room: &str) -> Result<Vec<String>, String> {
    let had = store.secrets(room)?;
    if had.is_empty() { store.keep_secrets(room, &[new_secret()], Source::Own) } else { Ok(had) }
}

/// Keeps `secret`, of the invite we came by, unless we are sure of one for the room already: from
/// then on no link lets its maker in with us.
pub fn first(store: &mut dyn ChatStore, room: &str, secret: &str) -> Result<Vec<String>, String> {
    let had = store.sure_secrets(room)?;
    match parse_secret(secret) {
        // (Who was let in here before it came is not told it by us: `Engine::tells`.)
        Some(s) if had.is_empty() => {
            let how = if store.knows_anyone(room)? { Source::Sure } else { Source::Own };
            store.forget_heard(room)?;
            store.keep_secrets(room, &[s], how)
        }
        _ => store.secrets(room),
    }
}

/// Shows that the signer of the link proof `said` knows `secret` of the chat `room`: it holds for
/// that proof only.
pub(crate) fn tag(secret: &str, room: &str, said: &str) -> String {
    let key: [u8; 32] = Sha256::digest(format!("backseat-room-secret-v1\n{secret}").as_bytes()).into();
    crate::hex(&crate::push::hmac(&key, format!("{room}\n{said}").as_bytes()))
}

/// Whether one of `tags` is of one of `secrets`.
pub(crate) fn tagged(tags: &[String], secrets: &[String], room: &str, said: &str) -> bool {
    secrets.iter().any(|s| {
        let ours = tag(s, room, said);
        tags.iter().take(MAX_SECRETS).any(|t| t.len() == ours.len() && t.bytes().zip(ours.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0)
    })
}

/// The security code of two people, the same on both sides: 60 digits, 30 for each one's key
/// (about 100 bits). Read out loud, it says that nobody is in between. None: not two keys.
pub fn security_code(a: &str, b: &str) -> Option<String> {
    let half = |key: &str| {
        let key: [u8; 32] = crate::unhex(key)?.try_into().ok()?;
        let h = Sha512::new().chain_update(b"backseat-security-code-v1\n").chain_update(key).finalize();
        Some(h.chunks(5).take(6).map(|c| format!("{:05}", c.iter().fold(0u64, |n, x| n << 8 | *x as u64) % 100_000)).collect::<String>())
    };
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    Some(half(lo)? + &half(hi)?)
}

impl Identity {
    /// Our security code with the person whose key is `key`.
    pub fn security_code(&self, key: &str) -> Option<String> {
        security_code(&self.public(), key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_reads_back_however_it_was_typed() {
        let s = new_secret();
        assert_eq!(parse_secret(&s), Some(s.clone()));
        assert_eq!(parse_secret(&s.to_lowercase()), Some(s.clone()));
        assert_ne!(s, new_secret());
        assert_eq!(parse_secret("OIL456789ABCDEFGHJKMNPQRST").as_deref(), Some("011456789ABCDEFGHJKMNPQRST"));
        for bad in ["", &s[1..], &format!("{s}0"), "U123456789ABCDEFGHJKMNPQRS", "é123456789ABCDEFGHJKMNPQR"] {
            assert_eq!(parse_secret(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_tag_is_of_one_secret_room_and_proof() {
        let (s, other) = (new_secret(), new_secret());
        let t = [tag(&s, "room:r", "said")];
        assert!(tagged(&t, &[other.clone(), s.clone()], "room:r", "said"));
        assert!(!tagged(&t, &[other], "room:r", "said"));
        assert!(!tagged(&t, std::slice::from_ref(&s), "room:q", "said"));
        assert!(!tagged(&t, std::slice::from_ref(&s), "room:r", "else"));
        assert!(!tagged(&[String::new()], &[s], "room:r", "said"));
    }

    #[test]
    fn a_security_code_is_the_same_on_both_sides_and_of_these_two_only() {
        let (a, b, c) = (Identity::generate(), Identity::generate(), Identity::generate());
        let code = a.security_code(&b.public()).unwrap();
        assert_eq!(b.security_code(&a.public()), Some(code.clone()));
        assert!(code.len() == 60 && code.bytes().all(|d| d.is_ascii_digit()));
        assert_ne!(a.security_code(&c.public()), Some(code.clone()));
        assert_ne!(c.security_code(&b.public()), Some(code));
        assert_eq!(a.security_code("no key"), None);
        // Kept as it is from version to version: two versions show two people one code.
        assert_eq!(security_code(&"11".repeat(32), &"22".repeat(32)).as_deref(), Some("662656151237692064072748853001122172034720713593846123015541"));
    }
}
