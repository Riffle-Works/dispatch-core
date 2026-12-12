//! A board's structure on Linear: each issue's `parent` (a sub-issue's
//! parent issue) and its `blockedBy` and `relatedTo` relations.
//!
//! Only links between tasks that are both on Linear cross. A task's parent
//! that is a project or milestone task is its place (see
//! [`containers`](crate::containers)), not a parent issue; a blocker the
//! board has but Linear lacks stays on the board, and a relation to an
//! issue the board has no task for stays on Linear.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::engine::LocalTask;
use crate::merge::Values;

/// The structure fields, as the canonical values name them.
pub const FIELDS: &[&str] = &["parent", "blockedBy", "relatedTo", "duplicateOf"];
const LISTS: &[&str] = &["blockedBy", "relatedTo"];
/// The fields that name one issue.
const ONE: &[&str] = &["parent", "duplicateOf"];
const PREFIX: &str = "linear:";

fn find<'t>(tasks: &'t [LocalTask], id: &str) -> Option<&'t LocalTask> {
    tasks.iter().find(|t| t.id == id)
}

/// The Linear issue a task is linked to.
fn issue_of(t: &LocalTask) -> Option<&str> {
    t.fields
        .get("external")
        .and_then(Value::as_str)
        .and_then(|e| e.strip_prefix(PREFIX))
}

/// The task linked to a Linear issue.
fn task_of<'t>(tasks: &'t [LocalTask], issue: &str) -> Option<&'t LocalTask> {
    tasks.iter().find(|t| issue_of(t) == Some(issue))
}

fn texts(v: Option<&Value>) -> Vec<&str> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn sorted(ids: impl IntoIterator<Item = String>) -> Value {
    let set: BTreeSet<String> = ids.into_iter().collect();
    Value::from(set.into_iter().collect::<Vec<_>>())
}

/// A task's structure as Linear ids: its parent's issue (null when the
/// parent is not an issue), and the issues of its linked blockers and
/// related tasks.
pub fn local_values(tasks: &[LocalTask], task: &LocalTask) -> Values {
    let mut out = Values::new();
    for field in ONE {
        let one = task
            .fields
            .get(*field)
            .and_then(Value::as_str)
            .and_then(|p| find(tasks, p))
            .and_then(issue_of);
        out.insert((*field).into(), one.map_or(Value::Null, Value::from));
    }
    for field in LISTS {
        let ids = texts(task.fields.get(*field))
            .into_iter()
            .filter_map(|id| find(tasks, id).and_then(issue_of))
            .map(str::to_owned);
        out.insert((*field).into(), sorted(ids));
    }
    out
}

/// An issue's values with its structure narrowed to the issues the board
/// has tasks for, so a link the board cannot hold never reads as a
/// difference. A parent outside the board reads as none.
pub fn known(tasks: &[LocalTask], remote: &Values) -> Values {
    let mut out = remote.clone();
    for field in ONE {
        if let Some(p) = remote.get(*field) {
            let kept = p
                .as_str()
                .filter(|id| task_of(tasks, id).is_some())
                .map_or(Value::Null, Value::from);
            out.insert((*field).into(), kept);
        }
    }
    for field in LISTS {
        if let Some(v) = remote.get(*field) {
            let ids = texts(Some(v))
                .into_iter()
                .filter(|id| task_of(tasks, id).is_some())
                .map(str::to_owned);
            out.insert((*field).into(), sorted(ids));
        }
    }
    out
}

/// A list to send for `field`: the board's, plus the issues Linear lists
/// that the board has no task for, so a push never drops those.
pub fn outgoing(tasks: &[LocalTask], field: &str, local: &Value, remote: &Values) -> Value {
    if !LISTS.contains(&field) {
        return local.clone();
    }
    let outside = texts(remote.get(field))
        .into_iter()
        .filter(|id| task_of(tasks, id).is_none())
        .map(str::to_owned);
    let mine = texts(Some(local)).into_iter().map(str::to_owned);
    sorted(mine.chain(outside))
}

/// What to set on a task for the structure Linear gives its issue. A
/// parent issue becomes the parent; no parent issue moves a task off an
/// issue parent to `home` (its milestone or project task, from its place).
/// Blockers and related tasks the board keeps off Linear stay.
pub fn patch(
    tasks: &[LocalTask],
    current: Option<&LocalTask>,
    field: &str,
    remote: &Value,
    home: Option<String>,
) -> Values {
    let mut out = Values::new();
    let now = |f: &str| current.and_then(|t| t.fields.get(f));
    if ONE.contains(&field) {
        if let Some(t) = remote.as_str().and_then(|id| task_of(tasks, id)) {
            if now(field).and_then(Value::as_str) != Some(t.id.as_str()) {
                out.insert(field.into(), Value::from(t.id.as_str()));
            }
        } else {
            let on_issue = now(field)
                .and_then(Value::as_str)
                .and_then(|p| find(tasks, p))
                .is_some_and(|p| issue_of(p).is_some());
            if on_issue {
                let to = if field == "parent" { home } else { None };
                out.insert(field.into(), to.map_or(Value::Null, Value::from));
            }
        }
        return out;
    }
    let off_linear = texts(now(field))
        .into_iter()
        .filter(|id| find(tasks, id).is_none_or(|t| issue_of(t).is_none()))
        .map(str::to_owned);
    let from_linear = texts(Some(remote))
        .into_iter()
        .filter_map(|id| task_of(tasks, id))
        .map(|t| t.id.clone());
    out.insert(field.into(), sorted(off_linear.chain(from_linear)));
    out
}

/// How many parents a task has above it, for making parents first.
pub fn depth(tasks: &[LocalTask], task: &LocalTask) -> usize {
    let mut at = task;
    for n in 0..32 {
        match at
            .fields
            .get("parent")
            .and_then(Value::as_str)
            .and_then(|p| find(tasks, p))
        {
            Some(p) => at = p,
            None => return n,
        }
    }
    32
}

/// Whether a value is empty: none, false, or an empty list.
pub fn empty(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null | Value::Bool(false)) => true,
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    }
}
