//! The post-quantum layer's primitives (0.5, the user's call 2026-12-09/10: added beside Ed25519,
//! not instead): ML-KEM-768 (a one-time key per link, with X25519: a hybrid), ML-DSA-65 (the
//! identity's second key, bound to the Ed25519 one), AES-256-GCM (the link's frames and file
//! pieces) and HKDF-SHA256. Through libcrypto (OpenSSL 3.5, shipped with GStreamer): no new
//! crate. Windows only (`cfg(pq)`, set by build.rs); elsewhere links go on as before.
//! Probe 2026-12-10: ML-KEM ~80 us a round, ML-DSA sign 0.74 ms, verify 0.14 ms.

use sha2::{Digest, Sha256};
use std::ffi::{c_char, c_int, c_void, CString};
use std::ptr::{null, null_mut};

type P = *mut c_void;

extern "C" {
    fn EVP_PKEY_CTX_new_from_name(lib: P, name: *const c_char, props: *const c_char) -> P;
    fn EVP_PKEY_CTX_new_from_pkey(lib: P, pkey: P, props: *const c_char) -> P;
    fn EVP_PKEY_CTX_free(ctx: P);
    fn EVP_PKEY_keygen_init(ctx: P) -> c_int;
    fn EVP_PKEY_generate(ctx: P, pkey: *mut P) -> c_int;
    fn EVP_PKEY_free(pkey: P);
    fn EVP_PKEY_get_raw_public_key(pkey: P, out: *mut u8, len: *mut usize) -> c_int;
    fn EVP_PKEY_get_raw_private_key(pkey: P, out: *mut u8, len: *mut usize) -> c_int;
    fn EVP_PKEY_new_raw_public_key_ex(lib: P, name: *const c_char, props: *const c_char, key: *const u8, len: usize) -> P;
    fn EVP_PKEY_new_raw_private_key_ex(lib: P, name: *const c_char, props: *const c_char, key: *const u8, len: usize) -> P;
    fn EVP_PKEY_encapsulate_init(ctx: P, params: P) -> c_int;
    fn EVP_PKEY_encapsulate(ctx: P, wrapped: *mut u8, wlen: *mut usize, secret: *mut u8, slen: *mut usize) -> c_int;
    fn EVP_PKEY_decapsulate_init(ctx: P, params: P) -> c_int;
    fn EVP_PKEY_decapsulate(ctx: P, secret: *mut u8, slen: *mut usize, wrapped: *const u8, wlen: usize) -> c_int;
    fn EVP_PKEY_derive_init(ctx: P) -> c_int;
    fn EVP_PKEY_derive_set_peer(ctx: P, peer: P) -> c_int;
    fn EVP_PKEY_derive(ctx: P, key: *mut u8, len: *mut usize) -> c_int;
    fn EVP_MD_CTX_new() -> P;
    fn EVP_MD_CTX_free(ctx: P);
    fn EVP_DigestSignInit_ex(ctx: P, pctx: *mut P, md: *const c_char, lib: P, props: *const c_char, pkey: P, params: P) -> c_int;
    fn EVP_DigestSign(ctx: P, sig: *mut u8, siglen: *mut usize, tbs: *const u8, tbslen: usize) -> c_int;
    fn EVP_DigestVerifyInit_ex(ctx: P, pctx: *mut P, md: *const c_char, lib: P, props: *const c_char, pkey: P, params: P) -> c_int;
    fn EVP_DigestVerify(ctx: P, sig: *const u8, siglen: usize, tbs: *const u8, tbslen: usize) -> c_int;
    fn EVP_CIPHER_fetch(lib: P, name: *const c_char, props: *const c_char) -> P;
    fn EVP_CIPHER_free(c: P);
    fn EVP_CIPHER_CTX_new() -> P;
    fn EVP_CIPHER_CTX_free(c: P);
    fn EVP_CIPHER_CTX_ctrl(c: P, kind: c_int, arg: c_int, ptr: *mut c_void) -> c_int;
    fn EVP_EncryptInit_ex2(c: P, cipher: P, key: *const u8, iv: *const u8, params: P) -> c_int;
    fn EVP_EncryptUpdate(c: P, out: *mut u8, outl: *mut c_int, inp: *const u8, inl: c_int) -> c_int;
    fn EVP_EncryptFinal_ex(c: P, out: *mut u8, outl: *mut c_int) -> c_int;
    fn EVP_DecryptInit_ex2(c: P, cipher: P, key: *const u8, iv: *const u8, params: P) -> c_int;
    fn EVP_DecryptUpdate(c: P, out: *mut u8, outl: *mut c_int, inp: *const u8, inl: c_int) -> c_int;
    fn EVP_DecryptFinal_ex(c: P, out: *mut u8, outl: *mut c_int) -> c_int;
}

const ML_KEM: &str = "ML-KEM-768";
const ML_DSA: &str = "ML-DSA-65";
const X25519: &str = "X25519";
const GCM_SET_IVLEN: c_int = 0x9;
const GCM_GET_TAG: c_int = 0x10;
const GCM_SET_TAG: c_int = 0x11;
pub const TAG: usize = 16;
pub const NONCE: usize = 12;

/// An owned EVP_PKEY.
struct Key(P);

// libcrypto keys may be used from any thread once made (their methods take no hidden locks
// that tie them to one).
unsafe impl Send for Key {}
unsafe impl Sync for Key {}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { EVP_PKEY_free(self.0) }
    }
}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn generate(alg: &str) -> Result<Key, String> {
    unsafe {
        let n = cstr(alg);
        let ctx = EVP_PKEY_CTX_new_from_name(null_mut(), n.as_ptr(), null());
        if ctx.is_null() {
            return Err(format!("{alg}: not in this libcrypto"));
        }
        let mut k: P = null_mut();
        let ok = EVP_PKEY_keygen_init(ctx) == 1 && EVP_PKEY_generate(ctx, &mut k) == 1;
        EVP_PKEY_CTX_free(ctx);
        if ok && !k.is_null() {
            Ok(Key(k))
        } else {
            Err(format!("{alg}: key not made"))
        }
    }
}

fn raw(k: &Key, private: bool) -> Result<Vec<u8>, String> {
    unsafe {
        let f = if private { EVP_PKEY_get_raw_private_key } else { EVP_PKEY_get_raw_public_key };
        let mut len = 0usize;
        if f(k.0, null_mut(), &mut len) != 1 {
            return Err("key length".into());
        }
        let mut v = vec![0u8; len];
        if f(k.0, v.as_mut_ptr(), &mut len) != 1 {
            return Err("key bytes".into());
        }
        v.truncate(len);
        Ok(v)
    }
}

fn from_raw(alg: &str, bytes: &[u8], private: bool) -> Result<Key, String> {
    unsafe {
        let n = cstr(alg);
        let k = if private {
            EVP_PKEY_new_raw_private_key_ex(null_mut(), n.as_ptr(), null(), bytes.as_ptr(), bytes.len())
        } else {
            EVP_PKEY_new_raw_public_key_ex(null_mut(), n.as_ptr(), null(), bytes.as_ptr(), bytes.len())
        };
        if k.is_null() {
            Err(format!("{alg}: not a key ({} bytes)", bytes.len()))
        } else {
            Ok(Key(k))
        }
    }
}

/// The identity's post-quantum signing key (ML-DSA-65), kept beside the Ed25519 one.
pub struct SignKey(Key);

impl SignKey {
    pub fn generate() -> Result<Self, String> {
        generate(ML_DSA).map(Self)
    }
    /// Its private key as stored (and moved with "Move the profile").
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        raw(&self.0, true)
    }
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        from_raw(ML_DSA, b, true).map(Self)
    }
    pub fn public(&self) -> Result<Vec<u8>, String> {
        raw(&self.0, false)
    }
    pub fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, String> {
        unsafe {
            let c = EVP_MD_CTX_new();
            let mut l = 0usize;
            let mut out = Vec::new();
            let ok = !c.is_null() && EVP_DigestSignInit_ex(c, null_mut(), null(), null_mut(), null(), self.0 .0, null_mut()) == 1 && EVP_DigestSign(c, null_mut(), &mut l, msg.as_ptr(), msg.len()) == 1 && {
                out = vec![0u8; l];
                EVP_DigestSign(c, out.as_mut_ptr(), &mut l, msg.as_ptr(), msg.len()) == 1
            };
            EVP_MD_CTX_free(c);
            if ok {
                out.truncate(l);
                Ok(out)
            } else {
                Err("ML-DSA: not signed".into())
            }
        }
    }
}

/// Whether `sig` is `public`'s ML-DSA-65 signature over `msg`.
pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let Ok(k) = from_raw(ML_DSA, public, false) else { return false };
    unsafe {
        let c = EVP_MD_CTX_new();
        let ok = !c.is_null() && EVP_DigestVerifyInit_ex(c, null_mut(), null(), null_mut(), null(), k.0, null_mut()) == 1 && EVP_DigestVerify(c, sig.as_ptr(), sig.len(), msg.as_ptr(), msg.len()) == 1;
        EVP_MD_CTX_free(c);
        ok
    }
}

/// One link's one-time keys: X25519 and ML-KEM-768, both made fresh for it.
pub struct Ephemeral {
    x: Key,
    kem: Key,
}

impl Ephemeral {
    pub fn generate() -> Result<Self, String> {
        Ok(Self { x: generate(X25519)?, kem: generate(ML_KEM)? })
    }
    /// (X25519 public, ML-KEM public) to send.
    pub fn publics(&self) -> Result<(Vec<u8>, Vec<u8>), String> {
        Ok((raw(&self.x, false)?, raw(&self.kem, false)?))
    }
    /// The X25519 secret with the other's public key.
    pub fn agree(&self, their_x: &[u8]) -> Result<Vec<u8>, String> {
        let peer = from_raw(X25519, their_x, false)?;
        unsafe {
            let ctx = EVP_PKEY_CTX_new_from_pkey(null_mut(), self.x.0, null());
            let mut l = 0usize;
            let mut out = Vec::new();
            let ok = !ctx.is_null() && EVP_PKEY_derive_init(ctx) == 1 && EVP_PKEY_derive_set_peer(ctx, peer.0) == 1 && EVP_PKEY_derive(ctx, null_mut(), &mut l) == 1 && {
                out = vec![0u8; l];
                EVP_PKEY_derive(ctx, out.as_mut_ptr(), &mut l) == 1
            };
            EVP_PKEY_CTX_free(ctx);
            if ok {
                out.truncate(l);
                Ok(out)
            } else {
                Err("X25519: not agreed".into())
            }
        }
    }
    /// The ML-KEM secret from what the other encapsulated to our public key.
    pub fn decapsulate(&self, wrapped: &[u8]) -> Result<Vec<u8>, String> {
        unsafe {
            let ctx = EVP_PKEY_CTX_new_from_pkey(null_mut(), self.kem.0, null());
            let mut l = 0usize;
            let mut out = Vec::new();
            let ok = !ctx.is_null() && EVP_PKEY_decapsulate_init(ctx, null_mut()) == 1 && EVP_PKEY_decapsulate(ctx, null_mut(), &mut l, wrapped.as_ptr(), wrapped.len()) == 1 && {
                out = vec![0u8; l];
                EVP_PKEY_decapsulate(ctx, out.as_mut_ptr(), &mut l, wrapped.as_ptr(), wrapped.len()) == 1
            };
            EVP_PKEY_CTX_free(ctx);
            if ok {
                out.truncate(l);
                Ok(out)
            } else {
                Err("ML-KEM: not decapsulated".into())
            }
        }
    }
}

/// A fresh ML-KEM secret for the other's public key: (what to send, the secret).
pub fn encapsulate(their_kem: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let k = from_raw(ML_KEM, their_kem, false)?;
    unsafe {
        let ctx = EVP_PKEY_CTX_new_from_pkey(null_mut(), k.0, null());
        let (mut wl, mut sl) = (0usize, 0usize);
        let (mut w, mut s) = (Vec::new(), Vec::new());
        let ok = !ctx.is_null() && EVP_PKEY_encapsulate_init(ctx, null_mut()) == 1 && EVP_PKEY_encapsulate(ctx, null_mut(), &mut wl, null_mut(), &mut sl) == 1 && {
            w = vec![0u8; wl];
            s = vec![0u8; sl];
            EVP_PKEY_encapsulate(ctx, w.as_mut_ptr(), &mut wl, s.as_mut_ptr(), &mut sl) == 1
        };
        EVP_PKEY_CTX_free(ctx);
        if ok {
            w.truncate(wl);
            s.truncate(sl);
            Ok((w, s))
        } else {
            Err("ML-KEM: not encapsulated".into())
        }
    }
}

fn hmac(key: &[u8], data: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let (mut ipad, mut opad) = ([0x36u8; 64], [0x5cu8; 64]);
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut h = Sha256::new();
    h.update(ipad);
    for d in data {
        h.update(d);
    }
    let inner = h.finalize();
    let mut o = Sha256::new();
    o.update(opad);
    o.update(inner);
    o.finalize().into()
}

/// HKDF-SHA256 (RFC 5869): 32 bytes for `info` from `ikm` and `salt`.
pub fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let prk = hmac(salt, &[ikm]);
    hmac(&prk, &[info, &[1u8]])
}

/// AES-256-GCM: `plain` sealed under `key` with `nonce`, the tag after the ciphertext.
pub fn seal(key: &[u8; 32], nonce: &[u8; NONCE], plain: &[u8]) -> Result<Vec<u8>, String> {
    seal_with("AES-256-GCM", key, nonce, plain)
}

/// `seal` with the GCM cipher `name`, `key` as long as that takes.
pub(crate) fn seal_with(name: &str, key: &[u8], nonce: &[u8; NONCE], plain: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let name = cstr(name);
        let cipher = EVP_CIPHER_fetch(null_mut(), name.as_ptr(), null());
        let c = EVP_CIPHER_CTX_new();
        let mut out = vec![0u8; plain.len() + TAG];
        let (mut l, mut f) = (0 as c_int, 0 as c_int);
        let ok = !c.is_null() && !cipher.is_null()
            && EVP_EncryptInit_ex2(c, cipher, null(), null(), null_mut()) == 1
            && EVP_CIPHER_CTX_ctrl(c, GCM_SET_IVLEN, NONCE as c_int, null_mut()) == 1
            && EVP_EncryptInit_ex2(c, null_mut(), key.as_ptr(), nonce.as_ptr(), null_mut()) == 1
            && EVP_EncryptUpdate(c, out.as_mut_ptr(), &mut l, plain.as_ptr(), plain.len() as c_int) == 1
            && EVP_EncryptFinal_ex(c, out.as_mut_ptr().add(l as usize), &mut f) == 1
            && EVP_CIPHER_CTX_ctrl(c, GCM_GET_TAG, TAG as c_int, out.as_mut_ptr().add(plain.len()) as *mut c_void) == 1;
        EVP_CIPHER_CTX_free(c);
        if !cipher.is_null() {
            EVP_CIPHER_free(cipher);
        }
        if ok {
            Ok(out)
        } else {
            Err("AES-GCM: not sealed".into())
        }
    }
}

/// The plain text of `sealed`, or Err when it was changed or is not for this key and nonce.
pub fn open(key: &[u8; 32], nonce: &[u8; NONCE], sealed: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() < TAG {
        return Err("AES-GCM: too short".into());
    }
    let (ct, tag) = sealed.split_at(sealed.len() - TAG);
    unsafe {
        let name = cstr("AES-256-GCM");
        let cipher = EVP_CIPHER_fetch(null_mut(), name.as_ptr(), null());
        let c = EVP_CIPHER_CTX_new();
        let mut out = vec![0u8; ct.len() + TAG];
        let mut tagv = tag.to_vec();
        let (mut l, mut f) = (0 as c_int, 0 as c_int);
        let ok = !c.is_null() && !cipher.is_null()
            && EVP_DecryptInit_ex2(c, cipher, null(), null(), null_mut()) == 1
            && EVP_CIPHER_CTX_ctrl(c, GCM_SET_IVLEN, NONCE as c_int, null_mut()) == 1
            && EVP_DecryptInit_ex2(c, null_mut(), key.as_ptr(), nonce.as_ptr(), null_mut()) == 1
            && EVP_DecryptUpdate(c, out.as_mut_ptr(), &mut l, ct.as_ptr(), ct.len() as c_int) == 1
            && EVP_CIPHER_CTX_ctrl(c, GCM_SET_TAG, TAG as c_int, tagv.as_mut_ptr() as *mut c_void) == 1
            && EVP_DecryptFinal_ex(c, out.as_mut_ptr().add(l as usize), &mut f) == 1;
        EVP_CIPHER_CTX_free(c);
        if !cipher.is_null() {
            EVP_CIPHER_free(cipher);
        }
        if ok {
            out.truncate((l + f) as usize);
            Ok(out)
        } else {
            Err("AES-GCM: changed or not ours".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two sides agree on the same secrets; a changed byte is refused.
    #[test]
    fn handshake_parts_agree() {
        let (a, b) = (Ephemeral::generate().unwrap(), Ephemeral::generate().unwrap());
        let ((ax, ak), (bx, _bk)) = (a.publics().unwrap(), b.publics().unwrap());
        assert_eq!(a.agree(&bx).unwrap(), b.agree(&ax).unwrap(), "X25519");
        let (wrapped, secret) = encapsulate(&ak).unwrap();
        assert_eq!(a.decapsulate(&wrapped).unwrap(), secret, "ML-KEM");
        assert_eq!(secret.len(), 32);
    }

    #[test]
    fn signatures_and_keys_round_trip() {
        let k = SignKey::generate().unwrap();
        let back = SignKey::from_bytes(&k.to_bytes().unwrap()).unwrap();
        let p = k.public().unwrap();
        assert_eq!(back.public().unwrap(), p, "the stored key is the same key");
        let s = back.sign(b"hello").unwrap();
        assert!(verify(&p, b"hello", &s));
        assert!(!verify(&p, b"hellO", &s), "another message");
        let other = SignKey::generate().unwrap().public().unwrap();
        assert!(!verify(&other, b"hello", &s), "another key");
    }

    #[test]
    fn sealed_frames_open_only_unchanged() {
        let key = hkdf(b"salt", b"secret", b"backseat pq c2s");
        let nonce = [7u8; NONCE];
        let s = seal(&key, &nonce, b"a chat frame").unwrap();
        assert_eq!(open(&key, &nonce, &s).unwrap(), b"a chat frame");
        let mut t = s.clone();
        t[3] ^= 1;
        assert!(open(&key, &nonce, &t).is_err(), "changed");
        assert!(open(&key, &[8u8; NONCE], &s).is_err(), "another nonce");
        assert!(open(&hkdf(b"salt", b"secret", b"other"), &nonce, &s).is_err(), "another key");
        assert_eq!(open(&key, &nonce, &seal(&key, &nonce, b"").unwrap()).unwrap(), b"");
    }

    /// RFC 5869 test case 1 (first 32 bytes of its OKM).
    #[test]
    fn hkdf_matches_the_rfc() {
        let ikm = [0x0bu8; 22];
        let salt: Vec<u8> = (0x00u8..=0x0c).collect();
        let info: Vec<u8> = (0xf0u8..=0xf9).collect();
        let okm = hkdf(&salt, &ikm, &info);
        let want = "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf";
        assert_eq!(okm.iter().map(|b| format!("{b:02x}")).collect::<String>(), want);
    }
}
