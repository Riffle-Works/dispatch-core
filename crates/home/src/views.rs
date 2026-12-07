//! Saved views: the `view` collection (name, scope, query, display options,
//! owner). Personal views live in the machine database, not here.
//!
//! Owned by lane B (B3) of `docs/plans/2026-12-06-linear-parity.md`.
//! Registered in `collection::kinds` by step C0; until the lane writes its
//! rules, each kind takes the basic ops on any object.

use serde_json::Value;

use crate::collection::{At, Change, Item, Kind, Refuse, any, basic};

pub const KINDS: &[Kind] = &[Kind {
    name: "view",
    lane: "B",
    decide,
}];

fn decide(_at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    basic(current, op, any)
}
