//! Sealing a change under a team key, and opening it.
//!
//! The clear header (team, project, device, epoch, outer id) is the AAD, so
//! none of it can be moved to another change. The sender signs the header,
//! the nonce and the ciphertext, so only a device on the list could have sent
//! it. See `docs/decisions/keys.md`.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::device::{DeviceKeys, DevicePub};
use crate::{KeyError, b64, derive, fail, message, random, unb64, unb64_array};

/// One epoch's team key.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct TeamKey([u8; 32]);

impl std::fmt::Debug for TeamKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TeamKey(..)")
    }
}

impl TeamKey {
    pub fn generate() -> TeamKey {
        TeamKey(random())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> TeamKey {
        TeamKey(bytes)
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The id the home files a change under: stable for one command id under
    /// one key, so a resent change is applied once, and meaningless without
    /// the key.
    pub fn outer_id(&self, cid: &str) -> String {
        b64(&derive::<16>(&self.0, b"dispatch/outer/v1", cid.as_bytes()))
    }
}

/// What the home can read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub team: String,
    pub project: String,
    pub device: String,
    pub epoch: u32,
    pub outer: String,
}

impl Header {
    /// The AAD: every field, length-prefixed in a fixed order.
    fn aad(&self) -> Vec<u8> {
        message(
            "dispatch/change/v1",
            &[
                self.team.as_bytes(),
                self.project.as_bytes(),
                self.device.as_bytes(),
                &self.epoch.to_be_bytes(),
                self.outer.as_bytes(),
            ],
        )
    }
}

/// A sealed change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    pub header: Header,
    pub nonce: String,
    pub ct: String,
    /// The sender's signature over the AAD, nonce and ciphertext.
    pub sig: String,
}

fn signed_part(aad: &[u8], nonce: &[u8], ct: &[u8]) -> Vec<u8> {
    message("dispatch/change-sig/v1", &[aad, nonce, ct])
}

/// Seal `plaintext` as `sender` under `key`.
pub fn seal(
    key: &TeamKey,
    header: Header,
    plaintext: &[u8],
    sender: &DeviceKeys,
) -> Result<Sealed, KeyError> {
    let aad = header.aad();
    let nonce: [u8; 24] = random();
    let ct = XChaCha20Poly1305::new(key.0.as_ref().into())
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| fail("could not seal"))?;
    let sig = sender.sign(&signed_part(&aad, &nonce, &ct));
    Ok(Sealed {
        header,
        nonce: b64(&nonce),
        ct: b64(&ct),
        sig,
    })
}

/// Check that `sender` signed `sealed`, without the key: the check `open`
/// makes first. A blind home uses it to refuse a value from a device not on
/// the list before storing it.
pub fn verify_sender(sealed: &Sealed, sender: &DevicePub) -> Result<(), KeyError> {
    if sender.id != sealed.header.device {
        return Err(fail("the change names another sender"));
    }
    let nonce: [u8; 24] = unb64_array(&sealed.nonce)?;
    let ct = unb64(&sealed.ct)?;
    sender.verify(&signed_part(&sealed.header.aad(), &nonce, &ct), &sealed.sig)
}

/// Open a sealed change, checking first that `sender` signed it.
pub fn open(key: &TeamKey, sealed: &Sealed, sender: &DevicePub) -> Result<Vec<u8>, KeyError> {
    verify_sender(sealed, sender)?;
    let aad = sealed.header.aad();
    let nonce: [u8; 24] = unb64_array(&sealed.nonce)?;
    let ct = unb64(&sealed.ct)?;
    XChaCha20Poly1305::new(key.0.as_ref().into())
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &ct,
                aad: &aad,
            },
        )
        .map_err(|_| fail("could not open"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(device: &DeviceKeys) -> Header {
        Header {
            team: "t1".into(),
            project: "p1".into(),
            device: device.id(),
            epoch: 0,
            outer: "o".into(),
        }
    }

    #[test]
    fn a_sealed_change_opens_with_the_key_and_the_senders_id() {
        let (key, me) = (TeamKey::generate(), DeviceKeys::generate());
        let sealed = seal(&key, header(&me), b"set status ready", &me).unwrap();
        assert_eq!(
            open(&key, &sealed, &me.public("me")).unwrap(),
            b"set status ready"
        );
    }

    #[test]
    fn a_flipped_bit_anywhere_is_refused() {
        let (key, me) = (TeamKey::generate(), DeviceKeys::generate());
        let sealed = seal(&key, header(&me), b"secret", &me).unwrap();
        let mut ct = unb64(&sealed.ct).unwrap();
        ct[0] ^= 1;
        let tampered = Sealed {
            ct: b64(&ct),
            ..sealed.clone()
        };
        assert!(open(&key, &tampered, &me.public("me")).is_err());
        let mut moved = sealed.clone();
        moved.header.project = "p2".into();
        assert!(
            open(&key, &moved, &me.public("me")).is_err(),
            "the header is bound"
        );
        let mut epoch = sealed;
        epoch.header.epoch = 1;
        assert!(open(&key, &epoch, &me.public("me")).is_err());
    }

    #[test]
    fn a_change_from_another_device_or_under_another_key_is_refused() {
        let (key, me, other) = (
            TeamKey::generate(),
            DeviceKeys::generate(),
            DeviceKeys::generate(),
        );
        let sealed = seal(&key, header(&me), b"x", &me).unwrap();
        assert!(open(&TeamKey::generate(), &sealed, &me.public("me")).is_err());
        // Someone with the key re-signs a change as if it were `me`'s.
        let forged = Sealed {
            sig: other.sign(b"anything"),
            ..sealed
        };
        assert!(open(&key, &forged, &me.public("me")).is_err());
    }

    #[test]
    fn the_sender_is_checked_without_the_key() {
        let (key, me, other) = (
            TeamKey::generate(),
            DeviceKeys::generate(),
            DeviceKeys::generate(),
        );
        let sealed = seal(&key, header(&me), b"x", &me).unwrap();
        verify_sender(&sealed, &me.public("me")).unwrap();
        assert!(verify_sender(&sealed, &other.public("other")).is_err());
        // Another device names `me` as the sender but can only sign as itself.
        let mut forged = seal(&key, header(&other), b"x", &other).unwrap();
        forged.header.device = me.id();
        assert!(verify_sender(&forged, &me.public("me")).is_err());
        let mut moved = sealed;
        moved.header.outer = "elsewhere".into();
        assert!(verify_sender(&moved, &me.public("me")).is_err());
    }

    #[test]
    fn the_outer_id_is_stable_per_key_and_hides_the_command_id() {
        let key = TeamKey::generate();
        assert_eq!(key.outer_id("c-1"), key.outer_id("c-1"));
        assert_ne!(key.outer_id("c-1"), key.outer_id("c-2"));
        assert_ne!(key.outer_id("c-1"), TeamKey::generate().outer_id("c-1"));
        // As long as a real id: a short one turns up by chance.
        let cid = "c-0f1e2d3c4b5a6978";
        assert!(!key.outer_id(cid).contains(cid));
    }
}
