//! The device list: a chain of signed entries. Founding, admitting and
//! removing a device are each signed by a device already on the list (or,
//! for an invite, by the new device carrying a credential a member signed),
//! and each names the hash of the entry before it. Every core walks the whole
//! chain; the home stores it and cannot add to it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::device::{DeviceKeys, DevicePub};
use crate::{KeyError, b64, fail, message, sha256};

/// A member's signed permission for whoever holds an invite to admit
/// themselves, until `expires_ms` by the home's clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credential {
    pub team: String,
    pub invite: String,
    pub expires_ms: i64,
    pub by: String,
    pub sig: String,
}

fn credential_message(team: &str, invite: &str, expires_ms: i64) -> Vec<u8> {
    message(
        "dispatch/invite-credential/v1",
        &[
            team.as_bytes(),
            invite.as_bytes(),
            &expires_ms.to_be_bytes(),
        ],
    )
}

impl Credential {
    pub fn new(team: &str, invite: &str, expires_ms: i64, by: &DeviceKeys) -> Credential {
        let sig = by.sign(&credential_message(team, invite, expires_ms));
        Credential {
            team: team.into(),
            invite: invite.into(),
            expires_ms,
            by: by.id(),
            sig,
        }
    }
}

/// What an entry does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Body {
    Found {
        team: String,
        founder: DevicePub,
        recovery: DevicePub,
    },
    Admit {
        device: DevicePub,
        credential: Option<Credential>,
    },
    Remove {
        device: String,
    },
}

/// One signed entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The hash of the entry before; empty for the founding entry.
    pub prev: String,
    pub body: Body,
    /// The signer's device id.
    pub by: String,
    pub sig: String,
}

/// An entry as the home stores it, with the home's time, which is the only
/// clock an invite's expiry is checked against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stored {
    pub entry: Entry,
    pub at_ms: i64,
}

fn signed_part(prev: &str, body: &Body) -> Result<Vec<u8>, KeyError> {
    let body = serde_json::to_vec(body).map_err(|_| fail("bad entry"))?;
    Ok(message("dispatch/roster/v1", &[prev.as_bytes(), &body]))
}

/// Sign an entry that follows `prev`.
pub fn sign(prev: &str, body: Body, by: &DeviceKeys) -> Result<Entry, KeyError> {
    let sig = by.sign(&signed_part(prev, &body)?);
    Ok(Entry {
        prev: prev.to_owned(),
        body,
        by: by.id(),
        sig,
    })
}

/// The hash the next entry names.
pub fn hash(entry: &Entry) -> Result<String, KeyError> {
    let bytes = serde_json::to_vec(entry).map_err(|_| fail("bad entry"))?;
    Ok(b64(&sha256(&bytes)))
}

/// The list as of the end of a chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    pub team: String,
    pub devices: BTreeMap<String, DevicePub>,
    /// The team's recovery key; on the list, never removable.
    pub recovery: String,
    /// The current epoch: how many removals there have been.
    pub epoch: u32,
    /// For each epoch, every device on the list at any time during it.
    pub epochs: Vec<BTreeSet<String>>,
    /// Every device that was ever on the list, removed ones included, so
    /// their earlier changes still verify.
    pub ever: BTreeMap<String, DevicePub>,
    /// When each epoch began, by the home's clock: epoch 0 at the founding,
    /// each later one at the removal that started it.
    pub started_ms: Vec<i64>,
    /// The hash of the last entry.
    pub head: String,
    /// Each invite used so far, and the device that admitted itself with it.
    used_invites: BTreeMap<String, String>,
}

impl Roster {
    /// A device on the list now.
    pub fn device(&self, id: &str) -> Option<&DevicePub> {
        self.devices.get(id)
    }

    /// The device that sent a change under `epoch` lined up at `at_ms`, if
    /// it was a member then. A change under an epoch is refused once the next
    /// epoch has begun, so a removed device cannot keep writing with the key
    /// it still holds.
    pub fn sender(&self, id: &str, epoch: u32, at_ms: i64) -> Option<&DevicePub> {
        let next = self.started_ms.get(epoch as usize + 1);
        if next.is_some_and(|start| at_ms >= *start) {
            return None;
        }
        self.ever.get(id).filter(|_| self.in_epoch(id, epoch))
    }

    /// The device that joined with `invite`, on the list still or not.
    pub fn joined_with(&self, invite: &str) -> Option<&str> {
        self.used_invites.get(invite).map(String::as_str)
    }

    /// Whether `device` was on the list at some time during `epoch`, so may
    /// have sent changes under it.
    pub fn in_epoch(&self, device: &str, epoch: u32) -> bool {
        self.epochs
            .get(epoch as usize)
            .is_some_and(|members| members.contains(device))
    }
}

/// Walk a whole chain and return the list it gives, or why it is invalid.
pub fn verify(chain: &[Stored]) -> Result<Roster, KeyError> {
    let (first, rest) = chain
        .split_first()
        .ok_or_else(|| fail("the device list is empty"))?;
    let Body::Found {
        team,
        founder,
        recovery,
    } = &first.entry.body
    else {
        return Err(fail("the device list does not start with a founding"));
    };
    if !first.entry.prev.is_empty() || first.entry.by != founder.id {
        return Err(fail("the founding is not signed by its founder"));
    }
    founder.verify(&signed_part("", &first.entry.body)?, &first.entry.sig)?;
    let mut roster = Roster {
        team: team.clone(),
        devices: BTreeMap::from([
            (founder.id.clone(), founder.clone()),
            (recovery.id.clone(), recovery.clone()),
        ]),
        recovery: recovery.id.clone(),
        epoch: 0,
        epochs: Vec::new(),
        ever: BTreeMap::from([
            (founder.id.clone(), founder.clone()),
            (recovery.id.clone(), recovery.clone()),
        ]),
        started_ms: vec![first.at_ms],
        head: hash(&first.entry)?,
        used_invites: BTreeMap::new(),
    };
    roster.epochs.push(roster.devices.keys().cloned().collect());
    for stored in rest {
        apply(&mut roster, stored)?;
    }
    Ok(roster)
}

/// Put a device on the list and count it in the current epoch.
fn admit(roster: &mut Roster, device: &DevicePub) {
    roster.devices.insert(device.id.clone(), device.clone());
    roster.ever.insert(device.id.clone(), device.clone());
    if let Some(current) = roster.epochs.last_mut() {
        current.insert(device.id.clone());
    }
}

fn apply(roster: &mut Roster, stored: &Stored) -> Result<(), KeyError> {
    let entry = &stored.entry;
    if entry.prev != roster.head {
        return Err(fail("an entry does not follow the one before it"));
    }
    let message = signed_part(&entry.prev, &entry.body)?;
    match &entry.body {
        Body::Found { .. } => return Err(fail("a team is founded once")),
        Body::Admit {
            device,
            credential: None,
        } => {
            let signer = roster
                .device(&entry.by)
                .ok_or_else(|| fail("admitted by a device not on the list"))?;
            signer.verify(&message, &entry.sig)?;
            admit(roster, device);
        }
        Body::Admit {
            device,
            credential: Some(cred),
        } => {
            // Self-admission with an invite: the new device signs, carrying a
            // credential a member signed for this invite, used once, in time.
            if entry.by != device.id {
                return Err(fail(
                    "an invite admission must be signed by the device it admits",
                ));
            }
            device.verify(&message, &entry.sig)?;
            let member = roster
                .device(&cred.by)
                .ok_or_else(|| fail("the invite is from a device not on the list"))?;
            member.verify(
                &credential_message(&cred.team, &cred.invite, cred.expires_ms),
                &cred.sig,
            )?;
            if cred.team != roster.team {
                return Err(fail("the invite is for another team"));
            }
            if stored.at_ms > cred.expires_ms {
                return Err(fail("the invite had expired"));
            }
            if roster.used_invites.contains_key(&cred.invite) {
                return Err(fail("the invite was already used"));
            }
            roster
                .used_invites
                .insert(cred.invite.clone(), device.id.clone());
            admit(roster, device);
        }
        Body::Remove { device } => {
            let signer = roster
                .device(&entry.by)
                .ok_or_else(|| fail("removed by a device not on the list"))?;
            signer.verify(&message, &entry.sig)?;
            if *device == roster.recovery {
                return Err(fail("the recovery key cannot be removed"));
            }
            if roster.devices.remove(device).is_none() {
                return Err(fail("removed a device that was not on the list"));
            }
            roster.epoch += 1;
            roster.epochs.push(roster.devices.keys().cloned().collect());
            roster.started_ms.push(stored.at_ms);
        }
    }
    roster.head = hash(entry)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Team {
        founder: DeviceKeys,
        recovery: DeviceKeys,
        chain: Vec<Stored>,
    }

    impl Team {
        fn found() -> Team {
            let (founder, recovery) = (DeviceKeys::generate(), DeviceKeys::generate());
            let body = Body::Found {
                team: "t1".into(),
                founder: founder.public("laptop"),
                recovery: recovery.public("recovery"),
            };
            let entry = sign("", body, &founder).unwrap();
            Team {
                founder,
                recovery,
                chain: vec![Stored { entry, at_ms: 0 }],
            }
        }

        fn push(&mut self, body: Body, by: &DeviceKeys, at_ms: i64) -> Result<Roster, KeyError> {
            let prev = verify(&self.chain)?.head;
            self.chain.push(Stored {
                entry: sign(&prev, body, by)?,
                at_ms,
            });
            verify(&self.chain)
        }
    }

    #[test]
    fn a_member_admits_and_removes_and_each_removal_starts_an_epoch() {
        let mut team = Team::found();
        let phone = DeviceKeys::generate();
        let founder = DeviceKeys::from_secret(&team.founder.to_secret()).unwrap();
        let roster = team
            .push(
                Body::Admit {
                    device: phone.public("phone"),
                    credential: None,
                },
                &founder,
                1,
            )
            .unwrap();
        assert_eq!(roster.devices.len(), 3);
        let roster = team
            .push(Body::Remove { device: phone.id() }, &founder, 2)
            .unwrap();
        assert_eq!((roster.epoch, roster.devices.len()), (1, 2));
        assert!(roster.in_epoch(&phone.id(), 0) && !roster.in_epoch(&phone.id(), 1));
        // The removed phone's epoch-0 changes count until the removal, not after.
        assert!(roster.sender(&phone.id(), 0, 1).is_some());
        assert!(roster.sender(&phone.id(), 0, 2).is_none());
        assert!(roster.sender(&phone.id(), 1, 3).is_none());
    }

    #[test]
    fn a_device_the_home_invents_is_rejected() {
        let mut team = Team::found();
        let (home, intruder) = (DeviceKeys::generate(), DeviceKeys::generate());
        let err = team
            .push(
                Body::Admit {
                    device: intruder.public("x"),
                    credential: None,
                },
                &home,
                1,
            )
            .unwrap_err();
        assert!(err.0.contains("not on the list"), "{err}");
    }

    #[test]
    fn a_tampered_or_reordered_chain_is_rejected() {
        let mut team = Team::found();
        let founder = DeviceKeys::from_secret(&team.founder.to_secret()).unwrap();
        let phone = DeviceKeys::generate();
        team.push(
            Body::Admit {
                device: phone.public("phone"),
                credential: None,
            },
            &founder,
            1,
        )
        .unwrap();
        let mut tampered = team.chain.clone();
        if let Body::Admit { device, .. } = &mut tampered[1].entry.body {
            device.name = "evil".into();
        }
        assert!(verify(&tampered).is_err(), "body changed after signing");
        let mut dropped = team.chain.clone();
        dropped.remove(0);
        assert!(verify(&dropped).is_err(), "no founding");
    }

    #[test]
    fn an_invite_admits_once_in_time_and_only_from_a_member() {
        let mut team = Team::found();
        let founder = DeviceKeys::from_secret(&team.founder.to_secret()).unwrap();
        let joiner = DeviceKeys::generate();
        let cred = Credential::new("t1", "inv-1", 100, &founder);
        let admit = |d: &DeviceKeys, c: &Credential| Body::Admit {
            device: d.public("new"),
            credential: Some(c.clone()),
        };
        let late = team.push(admit(&joiner, &cred), &joiner, 101).unwrap_err();
        assert!(late.0.contains("expired"), "{late}");
        team.chain.pop();
        team.push(admit(&joiner, &cred), &joiner, 50).unwrap();
        let second = DeviceKeys::generate();
        let again = team.push(admit(&second, &cred), &second, 60).unwrap_err();
        assert!(again.0.contains("already used"), "{again}");
        team.chain.pop();
        let forged = Credential::new("t1", "inv-2", 100, &DeviceKeys::generate());
        assert!(team.push(admit(&second, &forged), &second, 60).is_err());
    }

    #[test]
    fn the_recovery_key_cannot_be_removed() {
        let mut team = Team::found();
        let founder = DeviceKeys::from_secret(&team.founder.to_secret()).unwrap();
        let recovery = team.recovery.id();
        assert!(
            team.push(Body::Remove { device: recovery }, &founder, 1)
                .is_err()
        );
    }
}
