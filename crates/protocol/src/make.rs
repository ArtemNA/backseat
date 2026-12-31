//! Making a room on a server where anyone may (`ClientMsg::Create`), and a room's password.
//!
//! The server gives whoever asks for a room a task that takes an app a moment, and takes each
//! answer once and on the connection it was given on. So a request put together by hand or sent
//! again makes no room. It does not stop a program that has this code in it.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// More than this no server asks for: an app gives up instead of computing for minutes.
pub const MAX_BITS: u32 = 24;

fn hash(task: &str, answer: u64) -> [u8; 32] {
    // As text, so that a page can count it as well.
    Sha256::new().chain_update(b"backseat-make-v1:").chain_update(task).chain_update(b":").chain_update(answer.to_string()).finalize().into()
}

/// Whether the hash begins with `bits` zero bits.
pub fn solves(task: &str, bits: u32, answer: u64) -> bool {
    u64::from_be_bytes(hash(task, answer)[..8].try_into().unwrap()).leading_zeros() >= bits
}

/// The answer, after about 2^bits tries: not for a thread that draws or answers pings. None: more
/// than `MAX_BITS`.
pub fn solve(task: &str, bits: u32) -> Option<u64> {
    (bits <= MAX_BITS).then(|| solve_among(task, bits, 0..u64::MAX)).flatten()
}

/// The same among these only: a page tries a few at a time.
pub fn solve_among(task: &str, bits: u32, mut tries: std::ops::Range<u64>) -> Option<u64> {
    tries.find(|n| solves(task, bits, *n))
}

/// The shortest password of a room, in characters.
pub const MIN_PASSWORD: usize = 6;
const ROUNDS: u32 = 200_000;

/// What the server gets of a room's password. The room is in it, so one password in two rooms does
/// not show; and trying passwords against it is slow, though not impossible for a weak one.
/// PBKDF2-HMAC-SHA256, in hex. Slow: see `solve`.
pub fn lock(room: &str, password: &str) -> String {
    let out = pbkdf2(password.trim().as_bytes(), format!("backseat-lock-v1:{room}").as_bytes(), ROUNDS);
    out.iter().map(|b| format!("{b:02x}")).collect()
}

/// Shaped like what `lock` gives.
pub fn is_lock(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The first block, which is all that 32 bytes take.
fn pbkdf2(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let key = Hmac::<Sha256>::new_from_slice(password).expect("any key length");
    let mut u: [u8; 32] = key.clone().chain_update(salt).chain_update(1u32.to_be_bytes()).finalize().into_bytes().into();
    let mut out = u;
    for _ in 1..rounds {
        u = key.clone().chain_update(u).finalize().into_bytes().into();
        out.iter_mut().zip(u).for_each(|(o, u)| *o ^= u);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_its_tasks_own() {
        let n = solve("a task", 12).unwrap();
        assert!(solves("a task", 12, n) && !(0..n).any(|n| solves("a task", 12, n)));
        // (By chance one in 4096 would.)
        assert!(!solves("another task", 12, n));
        assert_eq!(solve("a task", MAX_BITS + 1), None);
    }

    #[test]
    fn the_hash_is_the_one_a_page_counts() {
        assert_eq!(hash("t", 7)[..4], [0x05, 0x28, 0xfe, 0x36]);
    }

    #[test]
    fn a_lock_is_pbkdf2_of_the_password_and_the_room() {
        // (Counted with Python's hashlib.pbkdf2_hmac.)
        assert_eq!(pbkdf2(b"password", b"salt", 4096)[..4], [0xc5, 0xe4, 0x78, 0xd5]);
        let l = lock("R1", " secret ");
        assert_eq!(l, "0376f0091b1e013ca5d0c18aa57ca0e05150167b87882fed136741ffb1f251c5");
        assert!(is_lock(&l) && !is_lock("secret") && l != lock("R2", "secret"));
    }
}
