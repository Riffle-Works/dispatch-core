//! People: the `person` collection per team line (handle, display name,
//! avatar, kind human or agent, devices, Linear and GitHub ids). Assignee,
//! creator and mentions resolve to people.
//!
//! Owned by lane C (C1, C2, C3) of `docs/plans/2026-12-06-linear-parity.md`.
//! Registered in `collection::kinds` by step C0; until the lane writes its
//! rules, each kind takes the basic ops on any object.

use serde_json::Value;

use crate::collection::{At, Change, Item, Kind, Refuse, any, basic};

pub const KINDS: &[Kind] = &[Kind {
    name: "person",
    lane: "C",
    decide,
}];

fn decide(_at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    basic(current, op, any)
}
