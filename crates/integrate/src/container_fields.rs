//! The fields a project or milestone carries to Linear and back, in the
//! canonical form both sides map to.
//!
//! A project: `title`, `body`, `startDate` and `dueDate` (Linear's start
//! and target dates, `YYYY-MM-DD`), `state` (Linear's project status type:
//! `planned`, `started`, `paused`, `completed`, `canceled`; `backlog` comes
//! in as `planned`) and `lead` (a Linear user id). A milestone: `title`,
//! `body`, `dueDate` (its target date) and `project` (the Linear project it
//! sits in). On the board a project's status and lead are its container
//! fields, which the board shows the sync as `containerStatus` and `lead`.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::engine::LocalTask;
use crate::map::day;
use crate::merge::{UNMAPPED, Values};
use crate::workspace::ContainerKind;

const PROJECT: &[&str] = &["title", "body", "startDate", "dueDate", "state", "lead"];
const MILESTONE: &[&str] = &["title", "body", "dueDate", "project"];
const STATES: &[&str] = &["planned", "started", "paused", "completed", "canceled"];

/// The fields a container of `kind` syncs.
pub fn fields(kind: ContainerKind) -> &'static [&'static str] {
    match kind {
        ContainerKind::Project => PROJECT,
        ContainerKind::Milestone => MILESTONE,
    }
}

fn text<'a>(t: &'a LocalTask, field: &str) -> Option<&'a str> {
    t.fields.get(field).and_then(Value::as_str)
}

/// A container task's values in Linear's terms. `project` is the Linear
/// project above a milestone; `people` maps board people to Linear users.
/// A lead no mapping names is unmapped and never sent.
pub fn local_values(
    t: &LocalTask,
    kind: ContainerKind,
    project: Option<String>,
    people: &BTreeMap<String, String>,
) -> Values {
    let mut v = Values::new();
    v.insert("title".into(), Value::from(text(t, "title").unwrap_or("")));
    v.insert(
        "body".into(),
        Value::from(text(t, "body").unwrap_or("").trim_end()),
    );
    v.insert("dueDate".into(), day(t.fields.get("dueDate")));
    match kind {
        ContainerKind::Project => {
            v.insert("startDate".into(), day(t.fields.get("startDate")));
            let state = text(t, "containerStatus").filter(|s| STATES.contains(s));
            v.insert("state".into(), state.map_or(Value::Null, Value::from));
            let lead = match text(t, "lead").filter(|l| !l.is_empty()) {
                None => Value::Null,
                Some(who) => people
                    .get(who)
                    .map_or(Value::from(UNMAPPED), |id| Value::from(id.as_str())),
            };
            v.insert("lead".into(), lead);
        }
        ContainerKind::Milestone => {
            v.insert("project".into(), project.map_or(Value::Null, Value::from));
        }
    }
    v
}

/// What to set on a container task for one field Linear gives: `None`
/// changes nothing (a lead no mapping names, a project the board lacks,
/// a status the board has no word for).
pub fn to_task(
    field: &str,
    value: &Value,
    project_task: impl Fn(&str) -> Option<String>,
    people: &BTreeMap<String, String>,
) -> Option<(String, Value)> {
    match field {
        "startDate" | "dueDate" => Some((field.into(), day(Some(value)))),
        "state" => {
            let word = match value.as_str()? {
                "backlog" => "planned",
                s if STATES.contains(&s) => s,
                _ => return None,
            };
            Some(("containerStatus".into(), Value::from(word)))
        }
        "lead" => match value.as_str() {
            None => Some(("lead".into(), Value::Null)),
            Some(id) => people
                .iter()
                .find(|(_, r)| r.as_str() == id)
                .map(|(local, _)| ("lead".into(), Value::from(local.as_str()))),
        },
        "project" => project_task(value.as_str()?).map(|p| ("parent".into(), Value::from(p))),
        _ => Some((field.into(), value.clone())),
    }
}
