//! A device's own keys: an Ed25519 key that signs, and a separate X25519 key
//! that team keys are sealed to. The private halves never leave this type
//! except through [`DeviceKeys::to_secret`], which the core writes to a
//! `0600` file; `Debug` never prints them.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::{KeyError, b64, derive, fail, unb64_array};

/// A device's public half: what goes on the device list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePub {
    /// The Ed25519 public key, which is also the device's id.
    pub id: String,
    /// The X25519 public key team keys are sealed to.
    pub dh: String,
    /// A name a person gave it, such as `laptop`.
    pub name: String,
}

impl DevicePub {
    /// Check that `sig` is this device's signature over `msg`.
    pub fn verify(&self, msg: &[u8], sig: &str) -> Result<(), KeyError> {
        let key =
            VerifyingKey::from_bytes(&unb64_array(&self.id)?).map_err(|_| fail("bad device id"))?;
        let sig = Signature::from_bytes(&unb64_array(sig)?);
        key.verify(msg, &sig)
            .map_err(|_| fail("signature does not verify"))
    }

    pub fn dh_bytes(&self) -> Result<[u8; 32], KeyError> {
        unb64_array(&self.dh)
    }
}

/// A device's private keys.
pub struct DeviceKeys {
    sign: SigningKey,
    dh: StaticSecret,
}

impl std::fmt::Debug for DeviceKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceKeys")
            .field("id", &self.id())
            .finish_non_exhaustive()
    }
}

/// The stored form: both private keys, base64.
#[derive(Serialize, Deserialize)]
struct Secret {
    sign: String,
    dh: String,
}

impl DeviceKeys {
    /// Fresh keys from the operating system's CSPRNG.
    pub fn generate() -> DeviceKeys {
        DeviceKeys {
            sign: SigningKey::generate(&mut OsRng),
            dh: StaticSecret::random_from_rng(OsRng),
        }
    }

    /// Keys derived from a 32-byte seed (a recovery phrase's entropy).
    pub fn from_seed(seed: &[u8; 32]) -> DeviceKeys {
        let sign = Zeroizing::new(derive::<32>(seed, b"dispatch/device/v1", b"sign"));
        let dh = Zeroizing::new(derive::<32>(seed, b"dispatch/device/v1", b"dh"));
        DeviceKeys {
            sign: SigningKey::from_bytes(&sign),
            dh: StaticSecret::from(*dh),
        }
    }

    /// The device's id: its Ed25519 public key.
    pub fn id(&self) -> String {
        b64(self.sign.verifying_key().as_bytes())
    }

    pub fn public(&self, name: &str) -> DevicePub {
        DevicePub {
            id: self.id(),
            dh: b64(PublicKey::from(&self.dh).as_bytes()),
            name: name.to_owned(),
        }
    }

    /// Sign `msg`; the signature as base64.
    pub fn sign(&self, msg: &[u8]) -> String {
        b64(&self.sign.sign(msg).to_bytes())
    }

    pub(crate) fn dh_secret(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.dh.to_bytes())
    }

    /// The private keys as JSON, for a file only this user can read.
    pub fn to_secret(&self) -> Zeroizing<String> {
        let secret = Secret {
            sign: b64(&self.sign.to_bytes()),
            dh: b64(&self.dh.to_bytes()),
        };
        Zeroizing::new(serde_json::to_string(&secret).unwrap_or_default())
    }

    pub fn from_secret(text: &str) -> Result<DeviceKeys, KeyError> {
        let secret: Secret = serde_json::from_str(text).map_err(|_| fail("bad device key file"))?;
        let sign = Zeroizing::new(unb64_array::<32>(&secret.sign)?);
        let dh = Zeroizing::new(unb64_array::<32>(&secret.dh)?);
        Ok(DeviceKeys {
            sign: SigningKey::from_bytes(&sign),
            dh: StaticSecret::from(*dh),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_verifies_only_for_its_message_and_device() {
        let (a, b) = (DeviceKeys::generate(), DeviceKeys::generate());
        let sig = a.sign(b"hello");
        assert!(a.public("a").verify(b"hello", &sig).is_ok());
        assert!(a.public("a").verify(b"hellp", &sig).is_err());
        assert!(b.public("b").verify(b"hello", &sig).is_err());
    }

    #[test]
    fn keys_round_trip_through_their_secret_form() {
        let keys = DeviceKeys::generate();
        let back = DeviceKeys::from_secret(&keys.to_secret()).unwrap();
        assert_eq!(back.public("x"), keys.public("x"));
    }

    #[test]
    fn a_seed_always_gives_the_same_keys() {
        let seed = [7u8; 32];
        assert_eq!(
            DeviceKeys::from_seed(&seed).public("r"),
            DeviceKeys::from_seed(&seed).public("r")
        );
        assert_ne!(
            DeviceKeys::from_seed(&seed).id(),
            DeviceKeys::from_seed(&[8u8; 32]).id()
        );
    }

    #[test]
    fn debug_never_prints_private_keys() {
        let keys = DeviceKeys::generate();
        let shown = format!("{keys:?}");
        let secret = keys.to_secret();
        let parsed: serde_json::Value = serde_json::from_str(&secret).unwrap();
        assert!(!shown.contains(parsed["sign"].as_str().unwrap()));
        assert!(!shown.contains(parsed["dh"].as_str().unwrap()));
        assert!(shown.contains(&keys.id()));
    }
}
