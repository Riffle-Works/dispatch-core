//! Projects and initiatives: the `update` collection (a status update with
//! health on any container) and the `initiative` collection.
//!
//! Owned by lane G (G1, G2, G3) of `docs/plans/2026-12-06-linear-parity.md`.
//! Registered in `collection::kinds` by step C0; until the lane writes its
//! rules, each kind takes the basic ops on any object.

use serde_json::Value;

use crate::collection::{At, Change, Item, Kind, Refuse, any, basic};

pub const KINDS: &[Kind] = &[
    Kind {
        name: "update",
        lane: "G",
        decide,
    },
    Kind {
        name: "initiative",
        lane: "G",
        decide,
    },
];

fn decide(_at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    basic(current, op, any)
}
