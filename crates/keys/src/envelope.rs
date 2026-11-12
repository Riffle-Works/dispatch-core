//! A team key sealed to one device (HPKE, RFC 9180 base mode), and signed by
//! a device on the list. The signature is what stops a hostile home from
//! handing a device a key of its own choosing: anyone can seal to a public
//! key, but only a member can sign.

use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::{Deserializable, Kem as KemTrait, OpModeR, OpModeS, Serializable};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::device::{DeviceKeys, DevicePub};
use crate::seal::TeamKey;
use crate::{KeyError, b64, fail, message, unb64};

type Kem = X25519HkdfSha256;

/// A team key for `device`, for one epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub team: String,
    pub epoch: u32,
    /// The device it is sealed to.
    pub device: String,
    /// HPKE's encapsulated key.
    pub enc: String,
    pub ct: String,
    /// The member that sealed it.
    pub by: String,
    pub sig: String,
}

fn info(team: &str, epoch: u32, device: &str) -> Vec<u8> {
    message(
        "dispatch/team-key/v1",
        &[team.as_bytes(), &epoch.to_be_bytes(), device.as_bytes()],
    )
}

fn signed_part(env: &Envelope) -> Vec<u8> {
    message(
        "dispatch/envelope-sig/v1",
        &[
            env.team.as_bytes(),
            &env.epoch.to_be_bytes(),
            env.device.as_bytes(),
            env.enc.as_bytes(),
            env.ct.as_bytes(),
            env.by.as_bytes(),
        ],
    )
}

/// Seal `key` to `to`, signed by `by`.
pub fn seal_key(
    key: &TeamKey,
    team: &str,
    epoch: u32,
    to: &DevicePub,
    by: &DeviceKeys,
) -> Result<Envelope, KeyError> {
    let recipient = <Kem as KemTrait>::PublicKey::from_bytes(&to.dh_bytes()?)
        .map_err(|_| fail("bad device key"))?;
    let (enc, ct) = hpke::single_shot_seal::<ChaCha20Poly1305, HkdfSha256, Kem, _>(
        &OpModeS::Base,
        &recipient,
        &info(team, epoch, &to.id),
        key.bytes(),
        &[],
        &mut OsRng,
    )
    .map_err(|_| fail("could not seal the key"))?;
    let mut env = Envelope {
        team: team.to_owned(),
        epoch,
        device: to.id.clone(),
        enc: b64(&enc.to_bytes()),
        ct: b64(&ct),
        by: by.id(),
        sig: String::new(),
    };
    env.sig = by.sign(&signed_part(&env));
    Ok(env)
}

/// Open an envelope sealed to `me`, after checking `signer` (who must be on
/// the list) signed it.
pub fn open_key(env: &Envelope, me: &DeviceKeys, signer: &DevicePub) -> Result<TeamKey, KeyError> {
    if env.by != signer.id || env.device != me.id() {
        return Err(fail(
            "the envelope is not from that member, or not for this device",
        ));
    }
    signer.verify(&signed_part(env), &env.sig)?;
    let secret = me.dh_secret();
    let mine = <Kem as KemTrait>::PrivateKey::from_bytes(secret.as_ref())
        .map_err(|_| fail("bad device key"))?;
    let enc = <Kem as KemTrait>::EncappedKey::from_bytes(&unb64(&env.enc)?)
        .map_err(|_| fail("bad envelope"))?;
    let bytes = Zeroizing::new(
        hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, Kem>(
            &OpModeR::Base,
            &mine,
            &enc,
            &info(&env.team, env.epoch, &env.device),
            &unb64(&env.ct)?,
            &[],
        )
        .map_err(|_| fail("could not open the envelope"))?,
    );
    let key: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| fail("bad key length"))?;
    Ok(TeamKey::from_bytes(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_member_seals_a_key_to_a_device_and_only_it_opens_it() {
        let (member, device, other) = (
            DeviceKeys::generate(),
            DeviceKeys::generate(),
            DeviceKeys::generate(),
        );
        let key = TeamKey::generate();
        let env = seal_key(&key, "t1", 3, &device.public("d"), &member).unwrap();
        assert_eq!(open_key(&env, &device, &member.public("m")).unwrap(), key);
        assert!(open_key(&env, &other, &member.public("m")).is_err());
    }

    #[test]
    fn an_envelope_sealed_by_a_non_member_is_refused_even_if_it_decrypts() {
        // A hostile home seals its own key to the device and signs as itself.
        let (member, device, home) = (
            DeviceKeys::generate(),
            DeviceKeys::generate(),
            DeviceKeys::generate(),
        );
        let env = seal_key(&TeamKey::generate(), "t1", 0, &device.public("d"), &home).unwrap();
        assert!(
            open_key(&env, &device, &member.public("m")).is_err(),
            "not signed by the member"
        );
        let relabelled = Envelope {
            by: member.id(),
            ..env
        };
        assert!(
            open_key(&relabelled, &device, &member.public("m")).is_err(),
            "signature does not verify"
        );
    }

    #[test]
    fn an_envelope_moved_to_another_epoch_or_team_is_refused() {
        let (member, device) = (DeviceKeys::generate(), DeviceKeys::generate());
        let env = seal_key(&TeamKey::generate(), "t1", 0, &device.public("d"), &member).unwrap();
        let later = Envelope {
            epoch: 1,
            ..env.clone()
        };
        assert!(open_key(&later, &device, &member.public("m")).is_err());
        let elsewhere = Envelope {
            team: "t2".into(),
            ..env
        };
        assert!(open_key(&elsewhere, &device, &member.public("m")).is_err());
    }
}
