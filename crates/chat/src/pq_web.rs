//! The post-quantum layer's primitives in a browser, as `pq` has them from libcrypto (which is
//! not there): the RustCrypto crates. Keys, signatures and encapsulations are the same bytes,
//! so a profile moves both ways and links are sealed with the app. `ml-kem` and `ml-dsa` have
//! had no independent audit; the link's keys come from X25519 too (`seal::derive`).

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::Aes256Gcm;
use ml_dsa::{ExpandedSigningKey, MlDsa65, Signature, VerifyingKey};
use ml_kem::kem::{Decapsulate, KeyExport};
use ml_kem::{DecapsulationKey768, EncapsulationKey768};
use x25519_dalek::{PublicKey, StaticSecret};

/// An AES-GCM nonce's length.
pub const NONCE: usize = 12;

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    Ok(b)
}

/// The identity's post-quantum signing key (ML-DSA-65), kept beside the Ed25519 one.
pub struct SignKey(ExpandedSigningKey<MlDsa65>);

// The expanded form is what libcrypto gives and the app keeps (`chat.key.pq`); the crate would
// rather have the seed, which that file does not hold.
#[allow(deprecated)]
impl SignKey {
    pub fn generate() -> Result<Self, String> {
        Ok(Self(ExpandedSigningKey::from_seed(&random::<32>()?.into())))
    }
    /// Its private key as stored (and moved with "Move the profile").
    pub fn to_bytes(&self) -> Result<Vec<u8>, String> {
        Ok(self.0.to_expanded().to_vec())
    }
    pub fn from_bytes(b: &[u8]) -> Result<Self, String> {
        Ok(Self(ExpandedSigningKey::from_expanded(b.try_into().map_err(|_| "ML-DSA: not a private key")?)))
    }
    pub fn public(&self) -> Result<Vec<u8>, String> {
        Ok(self.0.verifying_key().encode().to_vec())
    }
    pub fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, String> {
        Ok(self.0.sign_deterministic(msg, &[]).map_err(|_| "ML-DSA: not signed")?.encode().to_vec())
    }
}

/// Whether `sig` is `public`'s ML-DSA-65 signature over `msg`.
pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let (Ok(public), Ok(sig)) = (public.try_into(), sig.try_into()) else { return false };
    Signature::<MlDsa65>::decode(sig).is_some_and(|s| VerifyingKey::<MlDsa65>::decode(public).verify_with_context(msg, &[], &s))
}

/// One link's one-time keys: X25519 and ML-KEM-768.
pub struct Ephemeral {
    x: StaticSecret,
    kem: DecapsulationKey768,
}

impl Ephemeral {
    pub fn generate() -> Result<Self, String> {
        Ok(Self { x: random::<32>()?.into(), kem: DecapsulationKey768::from_seed(random::<64>()?.into()) })
    }
    /// Their public halves: (X25519, ML-KEM).
    pub fn publics(&self) -> Result<(Vec<u8>, Vec<u8>), String> {
        Ok((PublicKey::from(&self.x).as_bytes().to_vec(), self.kem.encapsulation_key().to_bytes().to_vec()))
    }
    /// The X25519 secret with their public key. An all-zero one (a key of small order) is
    /// refused, as libcrypto does.
    pub fn agree(&self, their_x: &[u8]) -> Result<Vec<u8>, String> {
        let theirs: [u8; 32] = their_x.try_into().map_err(|_| "X25519: not a public key")?;
        let secret = self.x.diffie_hellman(&theirs.into());
        if !secret.was_contributory() {
            return Err("X25519: no secret".into());
        }
        Ok(secret.as_bytes().to_vec())
    }
    /// The secret in an encapsulation made to our ML-KEM key.
    pub fn decapsulate(&self, wrapped: &[u8]) -> Result<Vec<u8>, String> {
        Ok(self.kem.decapsulate(wrapped.try_into().map_err(|_| "ML-KEM: not an encapsulation")?).to_vec())
    }
}

/// A new secret for the owner of `their_kem`: (what to send them, the secret).
pub fn encapsulate(their_kem: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let key = their_kem.try_into().ok().and_then(|k| EncapsulationKey768::new(k).ok()).ok_or("ML-KEM: not a public key")?;
    let (wrapped, secret) = key.encapsulate_deterministic(&random::<32>()?.into());
    Ok((wrapped.to_vec(), secret.to_vec()))
}

/// HKDF-SHA256, 32 bytes out.
pub fn hkdf(salt: &[u8], ikm: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf::Hkdf::<sha2_011::Sha256>::new(Some(salt), ikm).expand(info, &mut out).expect("32 bytes are few enough");
    out
}

/// AES-256-GCM: the sealed bytes with their tag.
pub fn seal(key: &[u8; 32], nonce: &[u8; NONCE], plain: &[u8]) -> Result<Vec<u8>, String> {
    Aes256Gcm::new(key.into()).encrypt(nonce.into(), plain).map_err(|_| "AES-GCM: not sealed".into())
}

/// Opens what `seal` made; an error when a byte, the key or the nonce differs.
pub fn open(key: &[u8; 32], nonce: &[u8; NONCE], sealed: &[u8]) -> Result<Vec<u8>, String> {
    Aes256Gcm::new(key.into()).decrypt(nonce.into(), sealed).map_err(|_| "AES-GCM: does not open".into())
}
