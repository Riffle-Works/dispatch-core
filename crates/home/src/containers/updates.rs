//! Updates on a container (G2): health and a Markdown body, posted by
//! anyone, edited or deleted only by who posted it. A container's health
//! is its latest update's; a container with an update schedule is late
//! once a whole period passes without one.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{CONTAINER, container, kind_of};
use crate::collection::{At, Change, Item, Refuse};
use crate::rules::Board;

pub const UPDATE: &str = "update";

/// The largest body an update holds.
pub const MAX_BODY: usize = 64 * 1024;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Health {
    OnTrack,
    AtRisk,
    OffTrack,
}

/// One update, as the collection holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    /// The project, initiative or milestone it is on.
    pub container: String,
    pub health: Health,
    /// Markdown.
    pub body: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Op {
    Post {
        container: String,
        health: Health,
        body: String,
    },
    Edit {
        health: Option<Health>,
        body: Option<String>,
    },
    Delete,
}

fn body_ok(body: &str) -> Result<(), Refuse> {
    if body.len() > MAX_BODY {
        return Err(Refuse::invalid(format!(
            "an update's body is at most {MAX_BODY} bytes"
        )));
    }
    Ok(())
}

pub(super) fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let op: Op = serde_json::from_value(op.clone())
        .map_err(|e| Refuse::invalid(format!("not an update op: {e}")))?;
    let actor = &at.stamp.actor;
    match op {
        Op::Post {
            container,
            health,
            body,
        } => {
            if current.is_some() {
                return Err(Refuse::conflict(format!("update `{}` exists", at.id)));
            }
            match kind_of(at.board, &container) {
                Some("project" | "initiative" | "milestone") => {}
                Some(kind) => {
                    return Err(Refuse::invalid(format!(
                        "`{container}` is a {kind}; updates go on a project, initiative or milestone"
                    )));
                }
                None => return Err(Refuse::not_found(format!("no task `{container}`"))),
            }
            body_ok(&body)?;
            Ok(Change::Put(json!(Update {
                container,
                health,
                body,
                author: actor.clone(),
                edited: false,
            })))
        }
        Op::Edit { health, body } => {
            let mut u = own(current, actor)?;
            if let Some(body) = body {
                body_ok(&body)?;
                u.body = body;
            }
            u.health = health.unwrap_or(u.health);
            u.edited = true;
            Ok(Change::Put(json!(u)))
        }
        Op::Delete => {
            own(current, actor)?;
            Ok(Change::Remove)
        }
    }
}

/// The update, if `actor` posted it.
fn own(current: Option<&Item>, actor: &str) -> Result<Update, Refuse> {
    let item = current.ok_or_else(|| Refuse::not_found("no such update"))?;
    let u: Update = serde_json::from_value(item.value.clone())
        .map_err(|e| Refuse::invalid(format!("an update reads back oddly: {e}")))?;
    if u.author != actor {
        return Err(Refuse::invalid(
            "only who posted an update edits or deletes it",
        ));
    }
    Ok(u)
}

/// A container's live updates with when each was posted, newest first.
pub fn updates(board: &Board, container: &str) -> Vec<(String, i64, Update)> {
    let mut out: Vec<(String, i64, Update)> = board
        .collections
        .get(UPDATE)
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .filter_map(|(id, item)| {
            let u: Update = serde_json::from_value(item.value.clone()).ok()?;
            (u.container == container).then(|| (id.clone(), item.created_ms, u))
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    out
}

/// A container's health: its latest update's.
pub fn health(board: &Board, container: &str) -> Option<Health> {
    updates(board, container).first().map(|(_, _, u)| u.health)
}

/// A container whose update is overdue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Late {
    /// When an update was due, in ms since the epoch.
    pub due_ms: i64,
    /// Who should post it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lead: Option<String>,
}

/// Whether `id` is late for an update at `now_ms`: it has a schedule and a
/// whole period passed since its latest update (or since the schedule was
/// set, before the first).
pub fn late(board: &Board, id: &str, now_ms: i64) -> Option<Late> {
    let c = container(board, id);
    let every = i64::from(c.update_every_days?);
    let since = match updates(board, id).first() {
        Some((_, at, _)) => *at,
        None => board.collections.get(CONTAINER)?.get(id)?.updated_ms,
    };
    let due_ms = since.saturating_add(every.saturating_mul(DAY_MS));
    (now_ms > due_ms).then_some(Late {
        due_ms,
        lead: c.lead,
    })
}
