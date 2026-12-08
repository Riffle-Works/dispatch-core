//! Templates: the `template` collection. A template holds a new task's
//! fields and its sub-tasks; `template.use` creates them, and a template
//! with a `schedule` makes one on the daily timer (recurring tasks).
//!
//! A template is `{name, description?, fields, children?, default?,
//! schedule?, lastRun?}`: `fields` are the new task's fields (`title`,
//! `body`, `labels`, `priority`, ... any task field), each child is the
//! fields of a sub-task, and `default` marks the one `template.use` takes
//! when none is named. `{date}` in a title becomes the day it was made.
//!
//! Owned by lane L (L1, L2) of `docs/plans/2026-12-06-linear-parity.md`.

mod recur;

use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Refuse, basic};
use crate::rules::Board;

pub use recur::{Date, Recurrence, day, due, iso, today};

pub const KINDS: &[Kind] = &[Kind {
    name: "template",
    lane: "L",
    decide,
}];

/// The most sub-tasks one template makes.
const MAX_CHILDREN: usize = 50;

fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let change = basic(current, op, shape)?;
    if let Change::Put(value) = &change {
        fits(at, value)?;
    }
    Ok(change)
}

/// A template on its own: a name, fields with a title, children that are
/// field sets with titles, and a schedule that parses.
fn shape(v: &Map<String, Value>) -> Result<(), Refuse> {
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() {
        return Err(Refuse::invalid("a template needs a name"));
    }
    let fields = v
        .get("fields")
        .and_then(Value::as_object)
        .ok_or_else(|| Refuse::invalid("a template's fields are an object of task fields"))?;
    titled(fields, "a template's fields")?;
    if let Some(children) = v.get("children").filter(|c| !c.is_null()) {
        let list = children
            .as_array()
            .ok_or_else(|| Refuse::invalid("a template's children are a list"))?;
        if list.len() > MAX_CHILDREN {
            return Err(Refuse::invalid(format!(
                "a template makes at most {MAX_CHILDREN} sub-tasks"
            )));
        }
        for child in list {
            let child = child
                .as_object()
                .ok_or_else(|| Refuse::invalid("each child is an object of task fields"))?;
            titled(child, "each child")?;
        }
    }
    for key in ["description", "lastRun"] {
        if v.get(key).is_some_and(|x| !x.is_string() && !x.is_null()) {
            return Err(Refuse::invalid(format!("a template's {key} is text")));
        }
    }
    if v.get("default")
        .is_some_and(|x| !x.is_boolean() && !x.is_null())
    {
        return Err(Refuse::invalid("a template's default is true or false"));
    }
    if let Some(schedule) = v.get("schedule").filter(|s| !s.is_null()) {
        Recurrence::from_value(schedule).map_err(Refuse::invalid)?;
    }
    Ok(())
}

fn titled(fields: &Map<String, Value>, what: &str) -> Result<(), Refuse> {
    let title = fields.get("title").and_then(Value::as_str).unwrap_or("");
    if title.trim().is_empty() {
        return Err(Refuse::invalid(format!("{what} need a title")));
    }
    if fields.contains_key("id") || fields.contains_key("parent") {
        return Err(Refuse::invalid(format!(
            "{what} cannot set `id` or `parent`; they are given when it is used"
        )));
    }
    Ok(())
}

/// A template against the others: its name is its own (ignoring case) and
/// at most one is the default.
fn fits(at: &At<'_>, value: &Value) -> Result<(), Refuse> {
    let name = value["name"].as_str().unwrap_or("");
    for (id, other) in at.others() {
        if other.value["name"]
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
        {
            return Err(Refuse::conflict(format!(
                "a template `{name}` is already `{id}`"
            )));
        }
        if value["default"] == true && other.value["default"] == true {
            return Err(Refuse::conflict(format!(
                "`{id}` is already the default template; unset it first"
            )));
        }
    }
    Ok(())
}

/// Every live template, by id.
pub fn live(board: &Board) -> impl Iterator<Item = (&str, &Item)> {
    board
        .collections
        .get("template")
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .map(|(id, item)| (id.as_str(), item))
}

/// A template's fields for one use: `over` laid on `fields`, and `{date}`
/// in the title made `date`.
pub fn fill(fields: &Value, over: Option<&Map<String, Value>>, date: &str) -> Map<String, Value> {
    let mut out = fields.as_object().cloned().unwrap_or_default();
    for (k, v) in over.into_iter().flatten() {
        out.insert(k.clone(), v.clone());
    }
    if let Some(title) = out.get("title").and_then(Value::as_str) {
        let title = title.replace("{date}", date);
        out.insert("title".into(), Value::from(title));
    }
    out
}
