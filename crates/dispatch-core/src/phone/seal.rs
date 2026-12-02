//! The end-to-end seal between a phone and this core, `dispatch-remote/1`,
//! byte for byte as `packages/remote/src/handshake.ts` defines it. The
//! relay in between sees the two public handshake messages and ciphertext.
//!
//! Each side has a static X25519 key: the core's reaches the phone in the
//! pairing code, the phone's is recorded here at pairing. A session adds one
//! ephemeral key per side and mixes three Diffie-Hellman results (Noise's KK
//! shape), plus the one-time pairing code while pairing. HKDF-SHA256 over all
//! of it, salted with a hash of every public key, gives one key per
//! direction; frames are ChaCha20-Poly1305 with counter nonces.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use hkdf::Hkdf;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};

const PROTOCOL: &str = "dispatch-remote/1";

/// A 32-byte key or secret.
pub type Key = [u8; 32];

/// The public half of a secret key.
pub fn public_of(secret: &Key) -> Key {
    PublicKey::from(&StaticSecret::from(*secret)).to_bytes()
}

/// Unpadded base64url, as the phone writes keys.
pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// A 32-byte key from base64url, padded or not; `None` for anything else.
pub fn key_from_b64(text: &str) -> Option<Key> {
    let bytes = URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).ok()?;
    bytes.try_into().ok()
}

/// A phone's opening message, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub phone_static: Key,
    pub phone_ephemeral: Key,
    /// The core key the phone expects, so a rotated key fails fast.
    pub expected: Key,
    /// While pairing: which offer's code the phone mixed in (never the code).
    pub pair: Option<String>,
    /// While pairing: what the phone calls itself.
    pub name: Option<String>,
}

/// Reads a hello off the wire, or `None` when it is not one.
pub fn parse_hello(value: &Value) -> Option<Hello> {
    if value["t"] != "hello" || value["v"] != 1 {
        return None;
    }
    let key = |field: &str| value[field].as_str().and_then(key_from_b64);
    let pair = value["pair"]
        .as_str()
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
    // The phone picks its name, so control characters (a terminal escape in
    // `phone list`) never get in.
    let name = value["name"]
        .as_str()
        .map(|n| {
            n.chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect::<String>()
                .trim()
                .to_owned()
        })
        .filter(|n| !n.is_empty());
    Some(Hello {
        phone_static: key("s")?,
        phone_ephemeral: key("e")?,
        expected: key("d")?,
        pair,
        name,
    })
}

/// Both directions' keys for one session, from this core's side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionKeys {
    pub send: Key,
    pub receive: Key,
}

fn dh(secret: &Key, public: &Key) -> Key {
    StaticSecret::from(*secret)
        .diffie_hellman(&PublicKey::from(*public))
        .to_bytes()
}

/// Answers a hello: the welcome to send in the clear and this session's
/// keys. `psk` is the pairing code while pairing; `ephemeral` a fresh secret.
pub fn answer(
    core: &Key,
    hello: &Hello,
    psk: Option<&Key>,
    ephemeral: &Key,
) -> (Value, SessionKeys) {
    let core_public = public_of(core);
    let ephemeral_public = public_of(ephemeral);
    let transcript = Sha256::new()
        .chain_update(PROTOCOL.as_bytes())
        .chain_update(core_public)
        .chain_update(hello.phone_static)
        .chain_update(hello.phone_ephemeral)
        .chain_update(ephemeral_public)
        .finalize();
    let mut ikm = Vec::with_capacity(128);
    ikm.extend_from_slice(&dh(ephemeral, &hello.phone_ephemeral)); // ee
    ikm.extend_from_slice(&dh(core, &hello.phone_ephemeral)); // es
    ikm.extend_from_slice(&dh(ephemeral, &hello.phone_static)); // se
    ikm.extend_from_slice(psk.unwrap_or(&[0; 32]));
    let mut okm = [0u8; 64];
    Hkdf::<Sha256>::new(Some(&transcript), &ikm)
        .expand(format!("{PROTOCOL} session keys").as_bytes(), &mut okm)
        .expect("64 bytes is a valid HKDF length");
    let mut phone_to_core = [0u8; 32];
    let mut core_to_phone = [0u8; 32];
    phone_to_core.copy_from_slice(&okm[..32]);
    core_to_phone.copy_from_slice(&okm[32..]);
    (
        json!({ "t": "welcome", "e": b64(&ephemeral_public) }),
        SessionKeys {
            send: core_to_phone,
            receive: phone_to_core,
        },
    )
}

/// One direction's AEAD. Nonces are a counter that is never sent: the relay
/// delivers in order, so a dropped, repeated or reordered frame fails to
/// open and the session ends rather than resynchronising.
pub struct Direction {
    cipher: ChaCha20Poly1305,
    counter: u64,
}

impl std::fmt::Debug for Direction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Direction")
            .field("counter", &self.counter)
            .finish_non_exhaustive()
    }
}

/// A frame that failed to open: tampered with, replayed or out of order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unopenable;

impl Direction {
    pub fn new(key: &Key) -> Direction {
        Direction {
            cipher: ChaCha20Poly1305::new(key.into()),
            counter: 0,
        }
    }

    fn next_nonce(&mut self) -> Nonce {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        nonce.into()
    }

    pub fn seal(&mut self, plaintext: &[u8]) -> Vec<u8> {
        let nonce = self.next_nonce();
        self.cipher
            .encrypt(&nonce, plaintext)
            .expect("sealing a frame in memory cannot fail")
    }

    pub fn open(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, Unopenable> {
        let nonce = self.next_nonce();
        self.cipher
            .decrypt(&nonce, ciphertext)
            .map_err(|_| Unopenable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // From `packages/remote` with every random draw fixed (secrets 0x01..0x06
    // repeated), by `.agents/ignore/phone-link/vectors.ts` in the monorepo.
    const HELLO: &str = r#"{"t":"hello","v":1,"e":"Xf7dO2vUf2-ijuFdlp1bsOpTd01Ii9r53xxuASSz7yI","s":"pOCSkrZRwni5dyxWn1-puxPZBrRqtoyd-dwrRAn4ogk","d":"zo060cy2M-x7cMF4FKXHbs0CloUFDTRHRboFhw5YfVk","pair":"0123456789abcdef","name":"iPhone"}"#;
    const WELCOME_E: &str = "rAGyIJ6GNU-4UyN7XeD0-rE8f8v0M6YcAZNpYX_s8Qs";
    const PHONE_TO_CORE: &str = "67d3fbd4a38499de9d7b5af361bbe5bc22bb7acdf4849a72e253b6e19d8da234";
    const CORE_TO_PHONE: &str = "4e2e688e862e3ef059b3dadf72406bbe08321b5a52e82c5c6321e104bd6c3a91";
    const UNPAIRED_PHONE_TO_CORE: &str =
        "644e8b5cc0682ecab7687ec27151b803db6e0dcb212308c4002db5dc2791beda";
    const SEALED_PING: &str = "434c08d8800888501206dfd7cb1c277c469ca4c42f578b624c93be0f089c0be7";
    const SEALED_READY: &str = "35f551cb24e054d94c7acb0a68fe77bd243ea4725876fcffdcb6fa700d798215fcf08393cfe9a5f1712c72af4ca3e0b9ff9c13d6c04daed3afb7bce727b6";

    pub(crate) fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub(crate) fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn hello() -> Hello {
        parse_hello(&serde_json::from_str(HELLO).unwrap()).unwrap()
    }

    #[test]
    fn keys_match_the_phones() {
        let h = hello();
        assert_eq!(h.expected, public_of(&[2; 32]));
        assert_eq!(h.phone_static, public_of(&[1; 32]));
        assert_eq!(h.pair.as_deref(), Some("0123456789abcdef"));
        assert_eq!(h.name.as_deref(), Some("iPhone"));
        let (welcome, keys) = answer(&[2; 32], &h, Some(&[5; 32]), &[4; 32]);
        assert_eq!(welcome["e"], WELCOME_E);
        assert_eq!(hex(&keys.receive), PHONE_TO_CORE);
        assert_eq!(hex(&keys.send), CORE_TO_PHONE);
        let (_, unpaired) = answer(&[2; 32], &h, None, &[4; 32]);
        assert_eq!(hex(&unpaired.receive), UNPAIRED_PHONE_TO_CORE);
    }

    #[test]
    fn frames_open_and_seal_like_the_phones() {
        let (_, keys) = answer(&[2; 32], &hello(), Some(&[5; 32]), &[4; 32]);
        let mut inbound = Direction::new(&keys.receive);
        let ping = inbound.open(&unhex(SEALED_PING)).unwrap();
        assert_eq!(hex(&ping), "0000000c7b2274223a2270696e67227d");
        let mut outbound = Direction::new(&keys.send);
        let ready = br#"{"t":"ready","name":"Mac","device":"abcd"}"#;
        let mut frame = (ready.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(ready);
        assert_eq!(hex(&outbound.seal(&frame)), SEALED_READY);
    }

    #[test]
    fn a_replayed_frame_does_not_open() {
        let (_, keys) = answer(&[2; 32], &hello(), Some(&[5; 32]), &[4; 32]);
        let mut inbound = Direction::new(&keys.receive);
        assert!(inbound.open(&unhex(SEALED_PING)).is_ok());
        assert_eq!(inbound.open(&unhex(SEALED_PING)), Err(Unopenable));
    }

    #[test]
    fn a_phone_name_keeps_no_control_characters() {
        let mut v: Value = serde_json::from_str(HELLO).unwrap();
        v["name"] = json!("Evil\u{1b}[2J\u{7}Phone");
        assert_eq!(
            parse_hello(&v).unwrap().name.as_deref(),
            Some("Evil[2JPhone")
        );
    }

    #[test]
    fn a_hello_missing_a_key_is_not_one() {
        let mut v: Value = serde_json::from_str(HELLO).unwrap();
        v["s"] = json!("short");
        assert!(parse_hello(&v).is_none());
        v = serde_json::from_str(HELLO).unwrap();
        v["v"] = json!(2);
        assert!(parse_hello(&v).is_none());
    }
}
