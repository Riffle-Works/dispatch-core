//! What crosses the relay, as `packages/remote/src/wire.ts` and `frames.ts`
//! define it, at three levels: the relay's own (sign-in, session ids,
//! control messages), a payload per session (a tag byte, then a public
//! handshake message or ciphertext), and inside the ciphertext a tunnel
//! frame (a 4-byte length, a JSON header, a raw body).

use std::fmt::Write as _;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// How long the session id prefixing a relayed binary frame is.
pub const SID_BYTES: usize = 8;

/// What a payload's first byte says the rest is.
pub mod tag {
    pub const HELLO: u8 = 1;
    pub const WELCOME: u8 = 2;
    pub const REJECT: u8 = 3;
    pub const SEALED: u8 = 4;
}

/// Close codes the relay sends.
pub mod close {
    /// A daemon's sign-in was missing or malformed.
    pub const BAD_AUTH: u16 = 4401;
    /// Another connection signed in with this relay id.
    pub const REPLACED: u16 = 4409;
}

/// This core's id at the relay: the first 32 hex characters of a hash of
/// its relay secret. The relay recomputes it from the secret, so knowing the
/// id (it is in every pairing code) does not let anyone sign in as it.
pub fn relay_id(secret: &[u8; 32]) -> String {
    let digest = Sha256::new()
        .chain_update(b"dispatch-remote/daemon-id\0")
        .chain_update(secret)
        .finalize();
    hex(&digest)[..32].to_owned()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// What a person compares on the Mac and the phone before pairing: 64 bits
/// of a hash of the core's public key, in four groups.
pub fn fingerprint(core_key: &[u8; 32]) -> String {
    let digest = Sha256::new()
        .chain_update(b"dispatch-remote/fingerprint\0")
        .chain_update(core_key)
        .finalize();
    let hex = hex(&digest[..8]);
    [&hex[0..4], &hex[4..8], &hex[8..12], &hex[12..16]].join(" ")
}

/// A relayed binary frame split into its session id (hex) and payload.
pub fn split_sid(frame: &[u8]) -> Option<(String, &[u8])> {
    (frame.len() > SID_BYTES).then(|| (hex(&frame[..SID_BYTES]), &frame[SID_BYTES..]))
}

/// A payload for session `sid` as the relay expects it from this core.
pub fn with_sid(sid: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(SID_BYTES + payload.len());
    for i in 0..SID_BYTES {
        out.push(u8::from_str_radix(sid.get(i * 2..i * 2 + 2).unwrap_or("00"), 16).unwrap_or(0));
    }
    out.extend_from_slice(payload);
    out
}

/// A public handshake message as a payload.
pub fn json_payload(tag: u8, value: &Value) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend_from_slice(value.to_string().as_bytes());
    out
}

/// Ciphertext as a payload.
pub fn sealed_payload(ciphertext: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + ciphertext.len());
    out.push(tag::SEALED);
    out.extend_from_slice(ciphertext);
    out
}

/// One tunnel frame: its header and body as bytes.
pub fn encode_frame(header: &Value, body: &[u8]) -> Vec<u8> {
    let head = header.to_string();
    let mut out = Vec::with_capacity(4 + head.len() + body.len());
    out.extend_from_slice(&u32::try_from(head.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(body);
    out
}

/// A tunnel frame back from its bytes, or `None` when it is not one.
pub fn decode_frame(bytes: &[u8]) -> Option<(Value, &[u8])> {
    let length = usize::try_from(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?)).ok()?;
    let head = bytes.get(4..4usize.checked_add(length)?)?;
    let header: Value = serde_json::from_slice(head).ok()?;
    header["t"].as_str()?;
    Some((header, &bytes[4 + length..]))
}

/// Percent-encodes a query value: everything but unreserved characters.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// What a pairing code carries. All of it but `code` is public.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub relay: String,
    pub relay_id: String,
    pub core_key: [u8; 32],
    pub id: String,
    pub code: [u8; 32],
    /// What the phone lists this machine as.
    pub name: String,
}

/// The `dispatch-remote://pair?v=2&…` link a QR code shows. Version 2 is
/// this core's API (JSON-RPC in the tunnel); version 1 was the old daemon's.
pub fn pairing_url(offer: &Offer) -> String {
    use super::seal::b64;
    let params = [
        ("v", "2".to_owned()),
        ("r", offer.relay.clone()),
        ("d", offer.relay_id.clone()),
        ("k", b64(&offer.core_key)),
        ("o", offer.id.clone()),
        ("c", b64(&offer.code)),
        ("n", offer.name.clone()),
    ];
    let query: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect();
    format!("dispatch-remote://pair?{}", query.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_fingerprint_is_four_groups_of_the_phones_digits() {
        assert_eq!(
            fingerprint(&super::super::seal::public_of(&[2; 32])),
            FINGERPRINT
        );
    }

    /// From `fingerprintOf` in the app's `src/relay/pairing.ts`.
    const FINGERPRINT: &str = "b998 e2bb cd44 85a3";

    #[test]
    fn the_relay_id_is_the_phones() {
        assert_eq!(relay_id(&[6; 32]), "09accfd64e23c6e3adb9e072f4664baf");
    }

    #[test]
    fn frames_read_and_write_like_the_phones() {
        let rpc = r#"{"jsonrpc":"2.0","id":1,"method":"core.status"}"#;
        let bytes = encode_frame(&json!({ "t": "rpc" }), rpc.as_bytes());
        assert_eq!(
            hex(&bytes),
            "0000000b7b2274223a22727063227d7b226a736f6e727063223a22322e30222c226964223a312c226d6574686f64223a22636f72652e737461747573227d"
        );
        let (header, body) = decode_frame(&bytes).unwrap();
        assert_eq!(header["t"], "rpc");
        assert_eq!(body, rpc.as_bytes());
        assert!(decode_frame(&bytes[..6]).is_none());
        assert!(decode_frame(&encode_frame(&json!({ "x": 1 }), b"")).is_none());
    }

    #[test]
    fn session_ids_round_trip() {
        let framed = with_sid("0011223344556677", &[9, 9]);
        let (sid, payload) = split_sid(&framed).unwrap();
        assert_eq!(sid, "0011223344556677");
        assert_eq!(payload, &[9, 9]);
    }

    #[test]
    fn a_pairing_link_escapes_what_a_query_must() {
        let url = pairing_url(&Offer {
            relay: "ws://127.0.0.1:8790".into(),
            relay_id: "09accfd64e23c6e3adb9e072f4664baf".into(),
            core_key: [0; 32],
            id: "0123456789abcdef".into(),
            code: [255; 32],
            name: "Wyat's Mac".into(),
        });
        assert!(url.starts_with("dispatch-remote://pair?v=2&r=ws%3A%2F%2F127.0.0.1%3A8790&"));
        assert!(url.ends_with("&n=Wyat%27s%20Mac"));
        assert!(url.contains("&c=__________"));
    }
}
