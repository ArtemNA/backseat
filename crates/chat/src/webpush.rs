//! A notification's request to a push service: the body encrypted for the phone's browser
//! (RFC 8291, "aes128gcm" of RFC 8188) and the header that says the phone let us (VAPID,
//! RFC 8292). Through libcrypto, as `pq`.

use crate::pq::hkdf;
use crate::push::{bytes, Address};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use std::ffi::{c_char, c_int, c_long, c_void};
use std::ptr::{null, null_mut};

type P = *mut c_void;

extern "C" {
    fn d2i_AutoPrivateKey(out: *mut P, der: *mut *const u8, len: c_long) -> P;
    fn d2i_PUBKEY(out: *mut P, der: *mut *const u8, len: c_long) -> P;
    fn i2d_PUBKEY(key: P, der: *mut *mut u8) -> c_int;
    fn EVP_PKEY_free(key: P);
    fn EVP_PKEY_CTX_new_from_pkey(lib: P, key: P, props: *const c_char) -> P;
    fn EVP_PKEY_CTX_free(ctx: P);
    fn EVP_PKEY_derive_init(ctx: P) -> c_int;
    fn EVP_PKEY_derive_set_peer(ctx: P, peer: P) -> c_int;
    fn EVP_PKEY_derive(ctx: P, out: *mut u8, len: *mut usize) -> c_int;
    fn EVP_MD_CTX_new() -> P;
    fn EVP_MD_CTX_free(ctx: P);
    fn EVP_DigestSignInit_ex(ctx: P, pctx: *mut P, md: *const c_char, lib: P, props: *const c_char, key: P, params: P) -> c_int;
    fn EVP_DigestSign(ctx: P, sig: *mut u8, len: *mut usize, data: *const u8, data_len: usize) -> c_int;
}

/// What stands before a P-256 key's bytes in DER: a private key's 32 (PKCS #8, no public part:
/// libcrypto works it out) and a public one's 65.
const PRIVATE: [u8; 35] = [0x30, 0x41, 2, 1, 0, 0x30, 0x13, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7, 4, 0x27, 0x30, 0x25, 2, 1, 1, 4, 0x20];
const PUBLIC: [u8; 26] = [0x30, 0x59, 0x30, 0x13, 6, 7, 0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1, 6, 8, 0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7, 3, 0x42, 0];

/// Who sends: a service may write there about a sender that floods it (Apple refuses without).
const CONTACT: &str = "https://github.com/ArtemNA/backseat";
/// How long a header is good for (RFC 8292: a day at most).
const GOOD_S: u64 = 3600;
const RECORD: u32 = 4096;

/// A P-256 key.
struct Key(P);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { EVP_PKEY_free(self.0) }
    }
}

type Read = unsafe extern "C" fn(*mut P, *mut *const u8, c_long) -> P;

impl Key {
    fn read(f: Read, der: &[u8]) -> Result<Self, String> {
        let mut at = der.as_ptr();
        let k = unsafe { f(null_mut(), &mut at, der.len() as c_long) };
        if k.is_null() { Err("not a P-256 key".into()) } else { Ok(Self(k)) }
    }

    fn private(k: &[u8; 32]) -> Result<Self, String> {
        Self::read(d2i_AutoPrivateKey, &[&PRIVATE[..], k].concat())
    }

    fn public(k: &[u8; 65]) -> Result<Self, String> {
        Self::read(d2i_PUBKEY, &[&PUBLIC[..], k].concat())
    }

    /// Its public half, uncompressed.
    fn point(&self) -> Result<[u8; 65], String> {
        let mut der = [0u8; PUBLIC.len() + 65];
        let len = unsafe { i2d_PUBKEY(self.0, null_mut()) };
        if len != der.len() as c_int {
            return Err("not a P-256 key".into());
        }
        let mut at = der.as_mut_ptr();
        unsafe { i2d_PUBKEY(self.0, &mut at) };
        Ok(der[PUBLIC.len()..].try_into().expect("65 bytes"))
    }

    fn agree(&self, with: &Key) -> Result<[u8; 32], String> {
        let (mut out, mut len) = ([0u8; 32], 32usize);
        let ok = unsafe {
            let ctx = EVP_PKEY_CTX_new_from_pkey(null_mut(), self.0, null());
            let ok = !ctx.is_null() && EVP_PKEY_derive_init(ctx) == 1 && EVP_PKEY_derive_set_peer(ctx, with.0) == 1 && EVP_PKEY_derive(ctx, out.as_mut_ptr(), &mut len) == 1;
            EVP_PKEY_CTX_free(ctx);
            ok
        };
        if ok && len == 32 { Ok(out) } else { Err("P-256: not agreed".into()) }
    }

    /// An ES256 signature (JWS: r and s, 32 bytes each).
    fn sign(&self, data: &[u8]) -> Result<[u8; 64], String> {
        let (mut der, mut len) = ([0u8; 80], 80usize);
        let ok = unsafe {
            let ctx = EVP_MD_CTX_new();
            let ok = !ctx.is_null()
                && EVP_DigestSignInit_ex(ctx, null_mut(), c"SHA256".as_ptr(), null_mut(), null(), self.0, null_mut()) == 1
                && EVP_DigestSign(ctx, der.as_mut_ptr(), &mut len, data.as_ptr(), data.len()) == 1;
            EVP_MD_CTX_free(ctx);
            ok
        };
        ok.then(|| raw_signature(&der[..len])).flatten().ok_or_else(|| "ES256: not signed".into())
    }
}

/// r and s of a DER signature: 0x30 len, then 0x02 len number, twice; a number has a zero before
/// it when its top bit is set and none at its start otherwise.
fn raw_signature(der: &[u8]) -> Option<[u8; 64]> {
    let mut out = [0u8; 64];
    let mut at = 2;
    for half in out.chunks_exact_mut(32) {
        let len = *der.get(at + 1)? as usize;
        let n = der.get(at + 2..at + 2 + len)?;
        let n = &n[n.iter().take_while(|b| **b == 0).count()..];
        half.get_mut(32usize.checked_sub(n.len())?..)?.copy_from_slice(n);
        at += 2 + len;
    }
    Some(out)
}

/// `plain` for the browser with these keys, as the service takes it.
fn encrypt(to: &Address, plain: &[u8], own: &[u8; 32], salt: &[u8; 16]) -> Result<Vec<u8>, String> {
    let (theirs, auth) = bytes::<65>(&to.p256dh).zip(bytes::<16>(&to.auth)).ok_or("not a browser's keys")?;
    let own = Key::private(own)?;
    let point = own.point()?;
    let shared = own.agree(&Key::public(&theirs)?)?;
    let ikm = hkdf(&auth, &shared, &[b"WebPush: info\0", &theirs[..], &point].concat());
    let key = hkdf(salt, &ikm, b"Content-Encoding: aes128gcm\0");
    let nonce = hkdf(salt, &ikm, b"Content-Encoding: nonce\0");
    // One record, the last: a 2 after it.
    let sealed = crate::pq::seal_with("AES-128-GCM", &key[..16], nonce[..12].try_into().expect("12 bytes"), &[plain, &[2]].concat())?;
    Ok([&salt[..], &RECORD.to_be_bytes(), &[65], &point, &sealed].concat())
}

/// The Authorization header of a request at `now_s` (Unix time).
fn vapid(to: &Address, now_s: u64) -> Result<String, String> {
    let origin = protocol::push::origin(&to.endpoint).ok_or("not a push service")?;
    let pair: [u8; 97] = bytes(&to.vapid).ok_or("not a VAPID key")?;
    let key = Key::private(pair[..32].try_into().expect("32 bytes"))?;
    let head = B64.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
    let claims = B64.encode(serde_json::json!({ "aud": origin, "exp": now_s + GOOD_S, "sub": CONTACT }).to_string());
    let signed = format!("{head}.{claims}");
    let sig = B64.encode(key.sign(signed.as_bytes())?);
    Ok(format!("vapid t={signed}.{sig}, k={}", B64.encode(key.point()?)))
}

/// `push::Job::request`.
pub(crate) fn request(to: &Address, body: &[u8]) -> Result<(String, Vec<u8>), String> {
    let (mut own, mut salt) = ([0u8; 32], [0u8; 16]);
    getrandom::getrandom(&mut own).and_then(|()| getrandom::getrandom(&mut salt)).map_err(|e| e.to_string())?;
    Ok((vapid(to, crate::now_ms() as u64 / 1000)?, encrypt(to, body, &own, &salt)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(vapid: &str) -> Address {
        Address {
            endpoint: "https://web.push.apple.com/x".into(),
            p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4".into(),
            auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
            vapid: vapid.into(),
            secret: String::new(),
            on: vec![],
        }
    }

    /// The key pair of RFC 8291's appendix A.
    const PAIR: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRwE_jP0qw3qcZFNtVgj9ztUlI9BMG2SBzLbuaWaUyhkgiAOWXp7e8JguhwieZhYCZLpOXMALzASooro8Gu7eOXsDw";

    /// RFC 8291, appendix A.
    #[test]
    fn encrypts_as_the_rfc_says() {
        let own = bytes("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw").unwrap();
        let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").unwrap();
        let body = encrypt(&address(""), b"When I grow up, I want to be a watermelon", &own, &salt).unwrap();
        assert_eq!(B64.encode(body), "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN");
    }

    #[test]
    fn a_signature_of_two_numbers() {
        let r = [&[0u8][..], &[0x80; 32]].concat();
        let der = [&[0x30, 0x46, 2, 33][..], &r, &[2, 31], &[7; 31]].concat();
        let raw = raw_signature(&der).unwrap();
        assert_eq!(raw[..32], [0x80; 32]);
        assert_eq!((raw[32], &raw[33..]), (0, &[7u8; 31][..]));
        assert_eq!(raw_signature(&der[..40]), None);
    }

    #[test]
    fn the_header_names_the_service() {
        let h = vapid(&address(PAIR), 1000).unwrap();
        let (t, k) = h.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(k, "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8", "the key's public half");
        let claims: serde_json::Value = serde_json::from_slice(&B64.decode(t.split('.').nth(1).unwrap()).unwrap()).unwrap();
        assert_eq!((claims["aud"].as_str(), claims["exp"].as_u64()), (Some("https://web.push.apple.com"), Some(4600)));
        assert!(vapid(&Address { endpoint: "https://example.com/x".into(), ..address(PAIR) }, 1000).is_err());
    }
}
