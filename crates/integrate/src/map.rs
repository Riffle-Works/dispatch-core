//! Mapping a task's fields to an issue's canonical values and back.
//!
//! A value with no counterpart is reported, never guessed: a status no
//! mapping names, a person no mapping names. Locally it becomes
//! [`UNMAPPED`], which the merge never pushes; coming in, the field is left
//! alone and its base kept, so it shows again until someone maps it.

use std::collections::BTreeMap;

use home::model::StatusModel;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::merge::{UNMAPPED, Values};
use crate::tracker::Provider;

/// How a project's words map to the service's.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Mapping {
    /// Dispatch status → Linear workflow state name. A status a Linear
    /// state shares its name with (any case) maps without an entry.
    #[serde(default)]
    pub statuses: BTreeMap<String, String>,
    /// The service's state names, as last read.
    #[serde(default)]
    pub states: Vec<String>,
    /// Dispatch assignee (`human:wyat`) → the service's user id or login.
    #[serde(default)]
    pub people: BTreeMap<String, String>,
    /// Post the board's new comments to the service. Off unless turned
    /// on: a comment there is readable by everyone the service shows it to.
    #[serde(default)]
    pub push_comments: bool,
    /// Linear: make the labels a task carries that the team lacks,
    /// instead of reporting them.
    #[serde(default)]
    pub create_labels: bool,
    /// Linear: keep projects and milestones in step with the board's
    /// `project` and `milestone` tasks, and each issue's place in them.
    #[serde(default)]
    pub containers: bool,
    /// Linear: the team's states with their types, in Linear's order, as
    /// read at the start of a pass. A status with no entry and no state of
    /// its name maps to the first state of its type.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub state_types: Vec<crate::tracker::State>,
}

/// A value that could not be mapped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Unmapped {
    pub task: String,
    pub field: String,
    pub value: String,
    /// `push` (a Dispatch value with no remote one) or `pull`.
    pub direction: String,
}

const PRIORITIES: &[(&str, i64)] = &[
    ("none", 0),
    ("urgent", 1),
    ("high", 2),
    ("medium", 3),
    ("low", 4),
];

/// A Dispatch priority as Linear's number; anything unknown is none.
pub fn priority_to_remote(p: &str) -> i64 {
    PRIORITIES
        .iter()
        .find(|(w, _)| *w == p)
        .map_or(0, |(_, n)| *n)
}

pub fn priority_to_local(n: i64) -> &'static str {
    PRIORITIES
        .iter()
        .find(|(_, v)| *v == n)
        .map_or("none", |(w, _)| w)
}

fn closed(model: &StatusModel, status: &str) -> bool {
    matches!(model.kind_of(status), "completed" | "canceled")
}

/// The Linear state a status maps to: the mapping's entry, else a state of
/// the same name. `None` is unmapped.
pub fn state_for(mapping: &Mapping, status: &str) -> Option<String> {
    mapping.statuses.get(status).cloned().or_else(|| {
        mapping
            .states
            .iter()
            .find(|s| s.eq_ignore_ascii_case(status))
            .cloned()
    })
}

/// The state a status names: [`state_for`]'s, else one of the team's.
fn named(mapping: &Mapping, status: &str) -> Option<String> {
    state_for(mapping, status).or_else(|| {
        mapping
            .state_types
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(status))
            .map(|s| s.name.clone())
    })
}

/// The Linear state a status maps to, by name ([`state_for`], or a state
/// the team has now, whether or not the connection lists it) or else by
/// type: `draft` (backlog) to the team's first backlog state, `working`
/// (started) to its first started one.
pub fn state_of(mapping: &Mapping, model: &StatusModel, status: &str) -> Option<String> {
    named(mapping, status).or_else(|| {
        let kind = model
            .statuses
            .iter()
            .find(|s| s.name == status)
            .map(|s| s.kind.as_str())?;
        mapping
            .state_types
            .iter()
            .find(|s| s.kind == kind)
            .map(|s| s.name.clone())
    })
}

/// The status a Linear state maps to: a mapping entry naming it, else a
/// status of the same name, else by the state's type the status the board
/// writes for it (`ready`, `working`, `landed`, `dropped`) or the first of
/// that type. `None` is unmapped.
pub fn status_for(mapping: &Mapping, model: &StatusModel, state: &str) -> Option<String> {
    mapping
        .statuses
        .iter()
        .find(|(_, s)| s.eq_ignore_ascii_case(state))
        .map(|(local, _)| local.clone())
        .or_else(|| {
            model
                .statuses
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(state))
                .map(|s| s.name.clone())
        })
        .or_else(|| {
            let kind = &mapping
                .state_types
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(state))?
                .kind;
            let r = &model.roles;
            [&r.ready, &r.dispatched, &r.landed, &r.dropped]
                .into_iter()
                .find(|role| model.kind_of(role) == kind)
                .cloned()
                .or_else(|| {
                    model
                        .statuses
                        .iter()
                        .find(|s| &s.kind == kind)
                        .map(|s| s.name.clone())
                })
        })
}

/// Whether a task's status already says what a Linear state says, so there
/// is nothing to send: the state reads as that status, or neither has a
/// name on the other side and the two are of one type. A board has fewer
/// words than a team, and sending its nearest one would lose the team's.
pub fn same_status(mapping: &Mapping, model: &StatusModel, status: &str, state: &str) -> bool {
    if status_for(mapping, model, state).as_deref() == Some(status) {
        return true;
    }
    named(mapping, status).is_none()
        && model.has(status)
        && !model
            .statuses
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case(state))
        && same_type(mapping, model, status, state)
}

/// Whether a status and a Linear state are of one workflow type.
pub fn same_type(mapping: &Mapping, model: &StatusModel, status: &str, state: &str) -> bool {
    mapping
        .state_types
        .iter()
        .any(|s| s.name.eq_ignore_ascii_case(state) && s.kind == model.kind_of(status))
}

/// A number as Linear keeps it: whole numbers as integers, none as null.
pub fn number(v: Option<&Value>) -> Value {
    let Some(v) = v else {
        return Value::Null;
    };
    if let Some(n) = v.as_i64() {
        return Value::from(n);
    }
    match v.as_f64() {
        Some(f) if f.fract() == 0.0 => format!("{f:.0}")
            .parse::<i64>()
            .map_or(Value::from(f), Value::from),
        Some(f) => Value::from(f),
        None => Value::Null,
    }
}

/// A day (`2026-12-10`) from a date or a time, or null.
pub fn day(v: Option<&Value>) -> Value {
    v.and_then(Value::as_str)
        .filter(|d| d.len() >= 10)
        .map_or(Value::Null, |d| Value::from(&d[..10]))
}

fn text<'a>(fields: &'a Values, name: &str) -> &'a str {
    fields.get(name).and_then(Value::as_str).unwrap_or("")
}

/// A task's values in the service's terms, and what could not be mapped.
pub fn to_remote(
    provider: Provider,
    task: &str,
    fields: &Values,
    model: &StatusModel,
    mapping: &Mapping,
) -> (Values, Vec<Unmapped>) {
    let mut out = Values::new();
    let mut missing = Vec::new();
    let mut unmapped = |field: &str, value: &str| {
        missing.push(Unmapped {
            task: task.to_owned(),
            field: field.to_owned(),
            value: value.to_owned(),
            direction: "push".into(),
        });
        Value::from(UNMAPPED)
    };
    out.insert("title".into(), Value::from(text(fields, "title")));
    out.insert("body".into(), Value::from(text(fields, "body").trim_end()));
    let status = text(fields, "status");
    let remote = match provider {
        Provider::Github => Value::from(if closed(model, status) {
            "closed"
        } else {
            "open"
        }),
        Provider::Linear => {
            state_of(mapping, model, status).map_or_else(|| unmapped("status", status), Value::from)
        }
    };
    out.insert("status".into(), remote);
    if provider == Provider::Linear {
        out.insert(
            "priority".into(),
            Value::from(priority_to_remote(text(fields, "priority"))),
        );
        out.insert("estimate".into(), number(fields.get("estimate")));
        out.insert("dueDate".into(), day(fields.get("dueDate")));
        let cycle = fields.get("cycle").and_then(|c| {
            c.as_u64()
                .or_else(|| c.get("number").and_then(Value::as_u64))
        });
        out.insert("cycle".into(), cycle.map_or(Value::Null, Value::from));
        out.insert(
            "archived".into(),
            Value::from(fields.get("archivedAt").is_some_and(|a| !a.is_null())),
        );
    }
    let mut labels: Vec<String> = fields
        .get("labels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        })
        .unwrap_or_default();
    labels.sort();
    labels.dedup();
    out.insert("labels".into(), Value::from(labels));
    let who = text(fields, "assignee");
    let assignee = if who.is_empty() || who == "none" {
        Value::Null
    } else {
        mapping
            .people
            .get(who)
            .map_or_else(|| unmapped("assignee", who), |r| Value::from(r.as_str()))
    };
    out.insert("assignee".into(), assignee);
    (out, missing)
}

/// The task value a service value maps to. `Ok(None)` changes nothing (an
/// open issue for a task that is already open); `Err` is unmapped.
pub fn to_local(
    provider: Provider,
    field: &str,
    value: &Value,
    current: &Values,
    model: &StatusModel,
    mapping: &Mapping,
) -> Result<Option<Value>, String> {
    let as_text = || value.as_str().unwrap_or("").to_owned();
    match field {
        "status" => match provider {
            Provider::Github => {
                let now = text(current, "status");
                Ok(match (as_text().as_str(), closed(model, now)) {
                    ("closed", false) => Some(Value::from(model.roles.landed.as_str())),
                    ("open", true) => Some(Value::from(model.roles.ready.as_str())),
                    _ => None,
                })
            }
            Provider::Linear => status_for(mapping, model, &as_text())
                .map(|s| Some(Value::from(s)))
                .ok_or_else(as_text),
        },
        "priority" => Ok(Some(Value::from(priority_to_local(
            value.as_i64().unwrap_or(0),
        )))),
        "estimate" => Ok(Some(number(Some(value)))),
        "dueDate" => Ok(Some(day(Some(value)))),
        "assignee" => match value.as_str() {
            None => Ok(Some(Value::from("none"))),
            Some(remote) => mapping
                .people
                .iter()
                .find(|(_, r)| *r == remote)
                .map(|(local, _)| Some(Value::from(local.as_str())))
                .ok_or_else(|| remote.to_owned()),
        },
        _ => Ok(Some(value.clone())),
    }
}
