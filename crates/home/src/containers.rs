//! Projects and initiatives (lane G of
//! `docs/plans/2026-12-06-linear-parity.md`).
//!
//! A container is a task of kind `project`, `initiative` or `milestone`. Its
//! own fields live in the `container` collection, keyed by the container's
//! task id: a status from its own vocabulary (not the issue workflow), a
//! lead, members and how often its lead posts an update (G1, G3). Updates
//! are the `update` collection: health and a Markdown body, posted on any
//! container (G2). A container's health is its latest update's.
//!
//! The `initiative` kind is the seam's placeholder from C0: initiatives are
//! tasks of kind `initiative`, with their fields in `container`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Refuse, any, basic};
use crate::rules::Board;

mod updates;

pub use updates::{Health, Late, UPDATE, Update, health, late, updates};

pub const CONTAINER: &str = "container";

pub const KINDS: &[Kind] = &[
    Kind {
        name: CONTAINER,
        lane: "G",
        decide,
    },
    Kind {
        name: UPDATE,
        lane: "G",
        decide: updates::decide,
    },
    Kind {
        name: "initiative",
        lane: "G",
        decide: placeholder,
    },
];

/// A project's statuses (G1).
pub const PROJECT_STATUSES: &[&str] = &["planned", "started", "paused", "completed", "canceled"];

/// An initiative's statuses (G3).
pub const INITIATIVE_STATUSES: &[&str] = &["proposed", "active", "completed", "canceled"];

/// The statuses a container of `kind` takes; `None` for a kind with no
/// container fields.
pub fn statuses_for(kind: &str) -> Option<&'static [&'static str]> {
    match kind {
        "project" => Some(PROJECT_STATUSES),
        "initiative" => Some(INITIATIVE_STATUSES),
        _ => None,
    }
}

/// A project's or initiative's own fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Container {
    /// From the kind's own statuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Who leads it (an initiative's owner): a person's handle or actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
    /// Who works on it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    /// How often its lead posts an update, in days; none means no schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_every_days: Option<u32>,
}

/// The kind of the live task `id`, when it is one.
pub fn kind_of<'b>(board: &'b Board, id: &str) -> Option<&'b str> {
    let task = board.live(id)?;
    Some(task.value("kind").and_then(Value::as_str).unwrap_or("task"))
}

/// The container fields of `id`, or the defaults.
pub fn container(board: &Board, id: &str) -> Container {
    board
        .collections
        .get(CONTAINER)
        .and_then(|items| items.get(id))
        .filter(|item| !item.removed)
        .and_then(|item| serde_json::from_value(item.value.clone()).ok())
        .unwrap_or_default()
}

fn shape(map: &Map<String, Value>) -> Result<Container, Refuse> {
    let c: Container = serde_json::from_value(Value::Object(map.clone()))
        .map_err(|e| Refuse::invalid(format!("not a container's fields: {e}")))?;
    for who in c.lead.iter().chain(&c.members) {
        if who.trim().is_empty() {
            return Err(Refuse::invalid("a lead or member names someone"));
        }
    }
    if c.update_every_days == Some(0) {
        return Err(Refuse::invalid("an update schedule is at least a day"));
    }
    Ok(c)
}

fn check(map: &Map<String, Value>) -> Result<(), Refuse> {
    shape(map).map(|_| ())
}

/// A container's fields: the item's id is a live project or initiative,
/// and its status one of that kind's.
fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let change = basic(current, op, check)?;
    let Change::Put(value) = &change else {
        return Ok(change);
    };
    let kind = kind_of(at.board, at.id)
        .ok_or_else(|| Refuse::not_found(format!("no task `{}` to hold these fields", at.id)))?;
    let statuses = statuses_for(kind).ok_or_else(|| {
        Refuse::invalid(format!(
            "`{}` is a {kind}; only a project or an initiative has these fields",
            at.id
        ))
    })?;
    let c = shape(value.as_object().unwrap_or(&Map::new()))?;
    if let Some(status) = &c.status
        && !statuses.contains(&status.as_str())
    {
        return Err(Refuse::invalid(format!(
            "a {kind}'s status is one of {}; got `{status}`",
            statuses.join(", ")
        )));
    }
    Ok(change)
}

fn placeholder(_at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    basic(current, op, any)
}
