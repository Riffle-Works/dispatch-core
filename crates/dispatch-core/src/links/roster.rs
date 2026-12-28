//! The team's device list, as a link keeps up with it.
//!
//! Every sync asks for the list, so a removal is seen on the next one. After
//! the first answer the core also says which list it has, by the hash of its
//! last entry, and a home whose list still ends there answers with that hash
//! alone.
//!
//! That answer gives a home no new power. It can only leave this core with
//! the list the home itself last sent on this link, whole and verified here,
//! and any home could always send that list again. A changed list still comes
//! whole and is verified from its founding. Nothing is held past the link.

use std::collections::BTreeMap;
use std::sync::Arc;

use kernel::rpc::{ErrorKind, RpcError};
use keys::roster::{self, Roster, Stored};
use serde_json::{Value, json};

use super::pipe::Pipe;

/// The device lists the other side of one pipe sent, by team.
#[derive(Debug, Default)]
pub struct Held {
    lists: BTreeMap<String, Arc<Roster>>,
    /// The other side is too old to be told what this core has.
    whole_only: bool,
}

/// The team's device list as it is now, checked here.
pub async fn roster(pipe: &mut Pipe, team: &str) -> Result<Arc<Roster>, RpcError> {
    let whole = json!({ "team": team });
    // Taken out until there is a good answer: after any other, the next
    // sync asks for the whole list.
    let held = pipe.held.lists.remove(team);
    let list = match held.filter(|_| !pipe.held.whole_only) {
        None => read(None, &pipe.call("team.roster", whole).await?)?,
        Some(held) => {
            let have = json!({ "team": team, "have": held.head });
            match pipe.call("team.roster", have).await {
                Err(e) if e.kind == ErrorKind::InvalidParams => {
                    pipe.held.whole_only = true;
                    read(None, &pipe.call("team.roster", whole).await?)?
                }
                answer => read(Some(held), &answer?)?,
            }
        }
    };
    pipe.held.lists.insert(team.to_owned(), list.clone());
    Ok(list)
}

/// The list an answer gives: a whole one, verified; or `held`, when the
/// answer names its head and nothing else.
fn read(held: Option<Arc<Roster>>, answer: &Value) -> Result<Arc<Roster>, RpcError> {
    if let Some(list) = held
        && answer["entries"].is_null()
        && answer["value"] == list.head.as_str()
    {
        return Ok(list);
    }
    let chain: Vec<Stored> = serde_json::from_value(answer["entries"].clone())
        .map_err(|e| RpcError::internal(format!("device list: {e}")))?;
    roster::verify(&chain)
        .map(Arc::new)
        .map_err(|e| RpcError::conflict(format!("the device list does not verify: {e}")))
}

#[cfg(test)]
mod tests {
    use keys::device::DeviceKeys;
    use keys::roster::{Body, sign};

    use super::*;

    /// A team of two whose second device was then removed: the chain before
    /// the removal and the one after.
    fn before_and_after() -> (Vec<Stored>, Vec<Stored>) {
        let (alice, bob) = (DeviceKeys::generate(), DeviceKeys::generate());
        let bodies = [
            Body::Found {
                team: "tm-a".into(),
                founder: alice.public("alice"),
                recovery: DeviceKeys::generate().public("recovery"),
            },
            Body::Admit {
                device: bob.public("bob"),
                credential: None,
            },
            Body::Remove { device: bob.id() },
        ];
        let mut chain: Vec<Stored> = Vec::new();
        for (at_ms, body) in (1..).zip(bodies) {
            let prev = chain
                .last()
                .map_or_else(String::new, |s| roster::hash(&s.entry).unwrap());
            let entry = sign(&prev, body, &alice).unwrap();
            chain.push(Stored { entry, at_ms });
        }
        (chain[..2].to_vec(), chain)
    }

    fn list(chain: &[Stored]) -> Arc<Roster> {
        Arc::new(roster::verify(chain).unwrap())
    }

    #[test]
    fn unchanged_is_worth_exactly_the_same_list_sent_again() {
        let (before, _) = before_and_after();
        let held = list(&before);
        let unchanged = read(Some(held.clone()), &json!({ "value": held.head })).unwrap();
        let replayed = read(None, &json!({ "entries": before })).unwrap();
        assert_eq!(unchanged, replayed);
    }

    #[test]
    fn unchanged_means_nothing_without_the_very_list_it_names() {
        let (before, after) = before_and_after();
        let (old, new) = (list(&before), list(&after));
        let of = |head: &str| json!({ "value": head });
        assert!(read(None, &of(&old.head)).is_err(), "nothing held");
        assert!(read(Some(new), &of(&old.head)).is_err(), "an older list");
        for answer in [json!({}), json!({ "value": null }), json!({ "n": 2 })] {
            assert!(read(Some(old.clone()), &answer).is_err(), "{answer}");
        }
    }

    #[test]
    fn a_list_sent_whole_replaces_the_held_one_and_is_verified() {
        let (before, mut after) = before_and_after();
        let old = list(&before);
        // Even beside a claim that nothing changed.
        let answer = json!({ "entries": after, "value": old.head });
        let now = read(Some(old.clone()), &answer).unwrap();
        assert_eq!((now.epoch, now.devices.len()), (1, 2));
        after[2].entry.sig.clone_from(&before[1].entry.sig);
        assert!(read(Some(old), &json!({ "entries": after })).is_err());
    }
}
