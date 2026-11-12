//! Published test vectors for the two constructions `keys` is built on.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, OpModeR};
use serde_json::Value;

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn vector(name: &str) -> Value {
    let path = format!("{}/tests/vectors/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// RFC 9180 appendix A.2, base mode: DHKEM(X25519, HKDF-SHA256), HKDF-SHA256,
/// ChaCha20-Poly1305. Opening with the recipient's key gives the published
/// plaintexts.
#[test]
fn rfc9180_base_x25519_sha256_chacha20poly1305_opens() {
    let v = vector("rfc9180-a2-base-x25519-sha256-chacha20poly1305.json");
    let sk =
        <X25519HkdfSha256 as hpke::Kem>::PrivateKey::from_bytes(&hex(v["skRm"].as_str().unwrap()))
            .unwrap();
    let enc =
        <X25519HkdfSha256 as hpke::Kem>::EncappedKey::from_bytes(&hex(v["enc"].as_str().unwrap()))
            .unwrap();
    let info = hex(v["info"].as_str().unwrap());
    let mut ctx = hpke::setup_receiver::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
        &OpModeR::Base,
        &sk,
        &enc,
        &info,
    )
    .unwrap();
    for e in v["encryptions"].as_array().unwrap() {
        let pt = ctx
            .open(
                &hex(e["ct"].as_str().unwrap()),
                &hex(e["aad"].as_str().unwrap()),
            )
            .unwrap();
        assert_eq!(pt, hex(e["pt"].as_str().unwrap()));
    }
}

/// draft-arciszewski-xchacha-03, appendix A.3.1.
#[test]
fn xchacha20poly1305_published_vector() {
    let v = vector("xchacha20poly1305-draft-a31.json");
    let key = hex(v["key"].as_str().unwrap());
    let nonce = hex(v["nonce"].as_str().unwrap());
    let aad = hex(v["aad"].as_str().unwrap());
    let cipher = XChaCha20Poly1305::new(key.as_slice().into());
    let sealed = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &hex(v["pt"].as_str().unwrap()),
                aad: &aad,
            },
        )
        .unwrap();
    let mut expected = hex(v["ct"].as_str().unwrap());
    expected.extend(hex(v["tag"].as_str().unwrap()));
    assert_eq!(sealed, expected);
}
