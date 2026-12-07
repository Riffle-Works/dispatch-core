//! Templates: the `template` collection. `task.create --template` fills
//! fields and children from one.
//!
//! Owned by lane L (L1, L2) of `docs/plans/2026-12-06-linear-parity.md`.
//! Registered in `collection::kinds` by step C0; until the lane writes its
//! rules, each kind takes the basic ops on any object.

use serde_json::Value;

use crate::collection::{At, Change, Item, Kind, Refuse, any, basic};

pub const KINDS: &[Kind] = &[Kind {
    name: "template",
    lane: "L",
    decide,
}];

fn decide(_at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    basic(current, op, any)
}
