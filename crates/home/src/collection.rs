//! Collections: every new kind of record in a project's line (labels,
//! people, cycles, views, templates, ...) behind one `Collection` command.
//!
//! The seam is generic: it finds the item, refuses ops on a removed one,
//! asks the kind's pure rules what the op changes, stores the answer and
//! announces it as `collection.changed`. What an item may hold and which
//! ops a kind takes is decided by that kind's module (`labels`, `people`,
//! `cycles`, ...), never here, so each lane edits only its own module.
//!
//! An item is a JSON object. A kind starts on `basic`: `put` replaces the
//! whole value, `patch` sets some of its keys, `remove` leaves a tombstone so
//! a late write from an offline edge is refused instead of bringing it back.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use sequence::Stamp;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::rules::{Ack, Board, HomeEvent, Refusal};

/// The oldest rules version that reads a `Collection` command.
pub const COLLECTION_RULES: u32 = 5;

/// One item of a collection, as the board holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    /// What the kind's rules last stored; `null` once removed.
    pub value: Value,
    /// The seq that last changed it.
    pub rev: u64,
    pub actor: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// A tombstone: removed, kept so late writes are refused.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

/// Every collection on a board: by kind, then by id.
pub type Collections = BTreeMap<String, BTreeMap<String, Item>>;

/// Why a kind refused an op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    /// The op or the value is not what the kind takes.
    Invalid,
    /// The item does not exist, or was removed.
    NotFound,
    /// The board holds something the op contradicts (a name taken, say).
    Conflict,
}

/// A kind's refusal: why, in a sentence the caller reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refuse {
    pub why: Why,
    pub reason: String,
}

impl Refuse {
    pub fn invalid(reason: impl Into<String>) -> Refuse {
        Refuse {
            why: Why::Invalid,
            reason: reason.into(),
        }
    }

    pub fn not_found(reason: impl Into<String>) -> Refuse {
        Refuse {
            why: Why::NotFound,
            reason: reason.into(),
        }
    }

    pub fn conflict(reason: impl Into<String>) -> Refuse {
        Refuse {
            why: Why::Conflict,
            reason: reason.into(),
        }
    }
}

/// What a kind's rules decide an op does to its item.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Store this as the item's value (creating it when new).
    Put(Value),
    /// Leave a tombstone.
    Remove,
    /// Nothing to change; the op is applied without a new seq.
    Unchanged,
}

/// What a kind's rules may read while deciding: the whole board (read
/// only), the stamp, and which item the op names.
#[derive(Debug, Clone, Copy)]
pub struct At<'a> {
    pub board: &'a Board,
    pub stamp: &'a Stamp,
    pub kind: &'a str,
    pub id: &'a str,
}

impl<'a> At<'a> {
    /// The live items of this kind other than the one named, for checks
    /// such as a unique name.
    pub fn others(&self) -> impl Iterator<Item = (&'a str, &'a Item)> + use<'a> {
        let id = self.id.to_owned();
        self.board
            .collections
            .get(self.kind)
            .into_iter()
            .flatten()
            .filter(move |(k, item)| **k != id && !item.removed)
            .map(|(k, item)| (k.as_str(), item))
    }
}

/// A kind's rules: pure, from the item as it stands (live or absent; the
/// seam handles tombstones) and the op, to the change.
pub type Decide = fn(&At<'_>, Option<&Item>, &Value) -> Result<Change, Refuse>;

/// One registered kind.
#[derive(Debug)]
pub struct Kind {
    /// Its name in commands, events and the snapshot.
    pub name: &'static str,
    /// The plan lane that owns its module.
    pub lane: &'static str,
    pub decide: Decide,
}

/// Every kind, from each lane's module. Adding a kind is a line in the
/// lane's own module's `KINDS`, never here.
pub fn kinds() -> impl Iterator<Item = &'static Kind> {
    [
        crate::labels::KINDS,
        crate::people::KINDS,
        crate::comments::KINDS,
        crate::cycles::KINDS,
        crate::containers::KINDS,
        crate::views::KINDS,
        crate::templates::KINDS,
        crate::customers::KINDS,
        crate::releases::KINDS,
        crate::automations::KINDS,
    ]
    .into_iter()
    .flatten()
}

pub fn kind(name: &str) -> Option<&'static Kind> {
    kinds().find(|k| k.name == name)
}

/// The ops every kind starts with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    /// Create the item, or replace its whole value.
    Put { value: Value },
    /// Set some keys of a live item's value.
    Patch { fields: Map<String, Value> },
    /// Remove a live item.
    Remove,
}

/// The rules of a kind that takes `Op`, with `check` deciding whether a
/// value (after a put or a patch) is one the kind holds.
pub fn basic(
    current: Option<&Item>,
    op: &Value,
    check: fn(&Map<String, Value>) -> Result<(), Refuse>,
) -> Result<Change, Refuse> {
    let op: Op = serde_json::from_value(op.clone())
        .map_err(|e| Refuse::invalid(format!("not an op this collection takes: {e}")))?;
    let next = match op {
        Op::Remove => {
            return match current {
                Some(_) => Ok(Change::Remove),
                None => Err(Refuse::not_found("no such item to remove")),
            };
        }
        Op::Put { value } => match value {
            Value::Object(map) => map,
            _ => return Err(Refuse::invalid("an item's value is an object")),
        },
        Op::Patch { fields } => {
            let Some(item) = current else {
                return Err(Refuse::not_found("no such item to patch"));
            };
            let mut map = item.value.as_object().cloned().unwrap_or_default();
            map.extend(fields);
            map
        }
    };
    check(&next)?;
    let next = Value::Object(next);
    if current.is_some_and(|item| item.value == next) {
        return Ok(Change::Unchanged);
    }
    Ok(Change::Put(next))
}

/// A `check` that takes any object.
pub fn any(_: &Map<String, Value>) -> Result<(), Refuse> {
    Ok(())
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

fn refused(kind: &str, id: &str, refuse: Refuse) -> Ack {
    Ack::Refused(Refusal::Collection {
        kind: kind.to_owned(),
        id: id.to_owned(),
        cause: refuse.why,
        reason: refuse.reason,
    })
}

/// Apply one op to the item `kind`/`id`.
pub(crate) fn apply(
    board: &mut Board,
    stamp: &Stamp,
    (kind, id, op): (&str, &str, &Value),
    events: &mut Vec<HomeEvent>,
) -> Ack {
    let Some(rules) = self::kind(kind) else {
        return Ack::Refused(Refusal::UnknownCollection {
            kind: kind.to_owned(),
        });
    };
    if id.trim().is_empty() {
        return refused(kind, id, Refuse::invalid("an item needs an id"));
    }
    let current = board.collections.get(kind).and_then(|items| items.get(id));
    if current.is_some_and(|item| item.removed) {
        return refused(
            kind,
            id,
            Refuse::not_found(format!("{kind} `{id}` was removed")),
        );
    }
    let at = At {
        board,
        stamp,
        kind,
        id,
    };
    let change = match (rules.decide)(&at, current, op) {
        Ok(change) => change,
        Err(refuse) => return refused(kind, id, refuse),
    };
    let created_ms = current.map_or(stamp.at_ms, |item| item.created_ms);
    let (value, removed) = match change {
        Change::Unchanged => return applied(stamp.seq - 1),
        Change::Put(value) => (value, false),
        Change::Remove => (Value::Null, true),
    };
    let item = Item {
        value,
        rev: stamp.seq,
        actor: stamp.actor.clone(),
        created_ms,
        updated_ms: stamp.at_ms,
        removed,
    };
    board
        .collections
        .entry(kind.to_owned())
        .or_default()
        .insert(id.to_owned(), item.clone());
    events.push(HomeEvent::Collection {
        kind: kind.to_owned(),
        id: id.to_owned(),
        item,
    });
    applied(stamp.seq)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(value: Value) -> Item {
        Item {
            value,
            rev: 1,
            actor: "a".into(),
            created_ms: 0,
            updated_ms: 0,
            removed: false,
        }
    }

    #[test]
    fn check_sees_the_value_after_a_patch() {
        fn named(map: &Map<String, Value>) -> Result<(), Refuse> {
            match map.get("name").and_then(Value::as_str) {
                Some(n) if !n.is_empty() => Ok(()),
                _ => Err(Refuse::invalid("needs a name")),
            }
        }
        let held = item(json!({ "name": "bug" }));
        let cleared = basic(
            Some(&held),
            &json!({ "op": "patch", "fields": { "name": "" } }),
            named,
        );
        assert_eq!(cleared.unwrap_err().why, Why::Invalid);
        let kept = basic(
            Some(&held),
            &json!({ "op": "patch", "fields": { "color": "red" } }),
            named,
        );
        assert_eq!(
            kept.unwrap(),
            Change::Put(json!({ "name": "bug", "color": "red" }))
        );
    }

    #[test]
    fn kind_names_are_unique() {
        let mut names: Vec<&str> = kinds().map(|k| k.name).collect();
        let all = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all);
    }
}
