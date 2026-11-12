//! Invite links. The secret sits after `#`, the part of a link that is never
//! sent to a server. The home files the sealed payload under an id derived
//! from the secret and hands it out once; it never holds the secret.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::roster::Credential;
use crate::{KeyError, b64, derive, fail, message, random, unb64, unb64_array};

/// An invite's secret.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct InviteSecret([u8; 32]);

impl std::fmt::Debug for InviteSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InviteSecret(..)")
    }
}

/// What the link opens: the team's keys so far and the credential to admit
/// oneself with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitePayload {
    pub team: String,
    /// Every epoch's key, base64, index = epoch.
    pub keys: Vec<String>,
    pub credential: Credential,
}

/// The payload as the home stores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedInvite {
    pub nonce: String,
    pub ct: String,
}

const PREFIX: &str = "dispatch-join:";

impl InviteSecret {
    pub fn generate() -> InviteSecret {
        InviteSecret(random())
    }

    /// The id the home files the invite under.
    pub fn id(&self) -> String {
        b64(&derive::<16>(&self.0, b"dispatch/invite/v1", b"id"))
    }

    fn key(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(derive::<32>(&self.0, b"dispatch/invite/v1", b"key"))
    }

    /// The link: the team and where its home is in the clear, the secret
    /// after `#`.
    pub fn link(&self, team: &str, home: &str) -> String {
        format!("{PREFIX}{team}@{home}#{}", b64(&self.0))
    }

    /// Read a link back into (team, home, secret).
    pub fn parse(link: &str) -> Result<(String, String, InviteSecret), KeyError> {
        let rest = link
            .trim()
            .strip_prefix(PREFIX)
            .ok_or_else(|| fail("not a Dispatch invite link"))?;
        let (place, secret) = rest
            .split_once('#')
            .ok_or_else(|| fail("the link has no secret"))?;
        let (team, home) = place
            .split_once('@')
            .ok_or_else(|| fail("the link names no home"))?;
        Ok((
            team.to_owned(),
            home.to_owned(),
            InviteSecret(unb64_array(secret)?),
        ))
    }

    pub fn seal(&self, payload: &InvitePayload) -> Result<SealedInvite, KeyError> {
        let plain = Zeroizing::new(serde_json::to_vec(payload).map_err(|_| fail("bad invite"))?);
        let nonce: [u8; 24] = random();
        let aad = message("dispatch/invite-payload/v1", &[self.id().as_bytes()]);
        let ct = XChaCha20Poly1305::new(self.key().as_ref().into())
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &plain,
                    aad: &aad,
                },
            )
            .map_err(|_| fail("could not seal the invite"))?;
        Ok(SealedInvite {
            nonce: b64(&nonce),
            ct: b64(&ct),
        })
    }

    pub fn open(&self, sealed: &SealedInvite) -> Result<InvitePayload, KeyError> {
        let nonce: [u8; 24] = unb64_array(&sealed.nonce)?;
        let aad = message("dispatch/invite-payload/v1", &[self.id().as_bytes()]);
        let plain = Zeroizing::new(
            XChaCha20Poly1305::new(self.key().as_ref().into())
                .decrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: &unb64(&sealed.ct)?,
                        aad: &aad,
                    },
                )
                .map_err(|_| fail("could not open the invite"))?,
        );
        serde_json::from_slice(&plain).map_err(|_| fail("bad invite"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::DeviceKeys;

    #[test]
    fn a_link_round_trips_and_opens_its_payload() {
        let secret = InviteSecret::generate();
        let member = DeviceKeys::generate();
        let payload = InvitePayload {
            team: "t1".into(),
            keys: vec![b64(&[1u8; 32])],
            credential: Credential::new("t1", &secret.id(), 99, &member),
        };
        let sealed = secret.seal(&payload).unwrap();
        let link = secret.link("t1", "m-abc");
        let (team, home, back) = InviteSecret::parse(&link).unwrap();
        assert_eq!((team.as_str(), home.as_str()), ("t1", "m-abc"));
        assert_eq!(back.id(), secret.id());
        assert_eq!(back.open(&sealed).unwrap(), payload);
    }

    #[test]
    fn another_secret_cannot_open_it_and_the_id_does_not_reveal_the_secret() {
        let secret = InviteSecret::generate();
        let member = DeviceKeys::generate();
        let payload = InvitePayload {
            team: "t".into(),
            keys: vec![],
            credential: Credential::new("t", "i", 0, &member),
        };
        let sealed = secret.seal(&payload).unwrap();
        assert!(InviteSecret::generate().open(&sealed).is_err());
        let link = secret.link("t", "h");
        let shared_part = link.split('#').next().unwrap();
        assert!(!shared_part.contains(&secret.id()) && !link.contains(&secret.id()));
    }
}
