//! `keys`: device keys, team keys, the signed device list, sealing and
//! opening. The design, the sealed format and the threat model are in
//! `docs/decisions/keys.md`; nothing here is invented cryptography.

pub mod device;
pub mod envelope;
pub mod invite;
pub mod recovery;
pub mod roster;
pub mod seal;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

/// Something did not verify, decrypt or parse. Deliberately vague: a caller
/// learns that it failed, not which byte was wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyError(pub String);

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeyError {}

pub(crate) fn fail(message: &str) -> KeyError {
    KeyError(message.to_owned())
}

/// Bytes as URL-safe base64 without padding, the form every key and
/// ciphertext takes on the wire.
pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Result<Vec<u8>, KeyError> {
    URL_SAFE_NO_PAD.decode(text).map_err(|_| fail("bad base64"))
}

/// Exactly `N` bytes from base64.
pub fn unb64_array<const N: usize>(text: &str) -> Result<[u8; N], KeyError> {
    unb64(text)?.try_into().map_err(|_| fail("wrong length"))
}

/// `N` bytes from the operating system's CSPRNG.
pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    OsRng.fill_bytes(&mut out);
    out
}

/// SHA-256 of a message.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// HKDF-SHA256: `N` bytes from `secret`, labelled by `info`.
pub fn derive<const N: usize>(secret: &[u8], salt: &[u8], info: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    // HKDF-SHA256 yields up to 8160 bytes; every N here is 32 or less.
    Hkdf::<Sha256>::new(Some(salt), secret)
        .expand(info, &mut out)
        .expect("HKDF output length is within bounds");
    out
}

/// A labelled message for signing or AAD: a fixed context string, then each
/// part length-prefixed, so bytes made for one purpose never verify another
/// and parts cannot run into each other.
pub fn message(context: &str, parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in std::iter::once(context.as_bytes()).chain(parts.iter().copied()) {
        out.extend_from_slice(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        out.extend_from_slice(part);
    }
    out
}
