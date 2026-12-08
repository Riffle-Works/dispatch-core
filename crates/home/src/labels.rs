//! Labels: the `label` collection. A label has a name, a colour, a
//! description, and may be archived; a label that is a `group` holds others
//! (their `parent`), and an `exclusive` group lets a task carry only one of
//! them, as Linear's single-select groups do.
//!
//! Tasks keep labels as names, so a label on a task resolves to the
//! registry by name (ignoring case), and a name nobody registered still
//! works. Renaming and merging are relabels across the board; `relabel` and
//! `apply` decide them, the methods carry them out.
//!
//! Owned by lane D (D1) of `docs/plans/2026-12-06-linear-parity.md`.

use serde_json::{Map, Value};

use crate::collection::{At, Change, Item, Kind, Refuse, basic};
use crate::rules::Board;

pub const KINDS: &[Kind] = &[Kind {
    name: "label",
    lane: "D",
    decide,
}];

fn decide(at: &At<'_>, current: Option<&Item>, op: &Value) -> Result<Change, Refuse> {
    let change = basic(current, op, shape)?;
    match &change {
        Change::Put(value) => fits(at, value)?,
        Change::Remove => {
            if children(at.board, at.id).next().is_some() {
                return Err(Refuse::conflict(
                    "the group still holds labels; move or merge them first",
                ));
            }
        }
        Change::Unchanged => {}
    }
    Ok(change)
}

/// A label's value on its own: a name, and the right kind of each key.
fn shape(v: &Map<String, Value>) -> Result<(), Refuse> {
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    if name.trim().is_empty() {
        return Err(Refuse::invalid("a label needs a name"));
    }
    if name.contains(',') {
        return Err(Refuse::invalid("a label's name has no commas"));
    }
    if let Some(color) = v.get("color").filter(|c| !c.is_null())
        && color.as_str().is_none_or(|c| c.trim().is_empty())
    {
        return Err(Refuse::invalid("a colour is text, such as `#e5484d`"));
    }
    for key in ["description", "parent"] {
        if v.get(key).is_some_and(|x| !x.is_string() && !x.is_null()) {
            return Err(Refuse::invalid(format!("a label's {key} is text")));
        }
    }
    for key in ["group", "exclusive", "archived"] {
        if v.get(key).is_some_and(|x| !x.is_boolean() && !x.is_null()) {
            return Err(Refuse::invalid(format!("a label's {key} is true or false")));
        }
    }
    if flag(v, "exclusive") && !flag(v, "group") {
        return Err(Refuse::invalid("only a group is exclusive"));
    }
    Ok(())
}

fn flag(v: &Map<String, Value>, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// A label against the rest of the registry: its parent is a live group
/// and not itself a group's child, and no sibling has its name.
fn fits(at: &At<'_>, value: &Value) -> Result<(), Refuse> {
    let v = value.as_object().cloned().unwrap_or_default();
    let parent = v.get("parent").and_then(Value::as_str);
    if let Some(parent) = parent {
        if flag(&v, "group") {
            return Err(Refuse::invalid("groups do not nest"));
        }
        let group = at
            .others()
            .find(|(id, _)| *id == parent)
            .map(|(_, item)| item);
        if !group.is_some_and(|g| g.value["group"] == true) {
            return Err(Refuse::invalid(format!("no label group `{parent}`")));
        }
    } else if !flag(&v, "group") && children(at.board, at.id).next().is_some() {
        return Err(Refuse::conflict("the group still holds labels"));
    }
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    let taken = at.others().any(|(_, item)| {
        item.value["parent"].as_str() == parent
            && item.value["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
    });
    if taken {
        return Err(Refuse::conflict(format!(
            "a label `{name}` is already there"
        )));
    }
    Ok(())
}

/// Live labels whose parent is `group`.
fn children<'b>(board: &'b Board, group: &'b str) -> impl Iterator<Item = (&'b str, &'b Item)> {
    live(board).filter(move |(_, item)| item.value["parent"].as_str() == Some(group))
}

/// Every live label, by id.
pub fn live(board: &Board) -> impl Iterator<Item = (&str, &Item)> {
    board
        .collections
        .get("label")
        .into_iter()
        .flatten()
        .filter(|(_, item)| !item.removed)
        .map(|(id, item)| (id.as_str(), item))
}

/// The registered label a task's label names, ignoring case. Groups are
/// not put on tasks, so they never match.
pub fn named<'b>(board: &'b Board, name: &str) -> Option<(&'b str, &'b Item)> {
    live(board).find(|(_, item)| {
        item.value["group"] != true
            && item.value["name"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
    })
}

/// A task's labels after adding `add` and taking away `remove`. A label
/// from an exclusive group replaces the group's others; a name that is
/// registered takes the registry's spelling; each name is kept once.
pub fn apply(board: &Board, labels: &[String], add: &[String], remove: &[String]) -> Vec<String> {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let mut out: Vec<String> = labels
        .iter()
        .filter(|l| !remove.iter().any(|r| same(r, l)))
        .cloned()
        .collect();
    for name in add {
        let registered = named(board, name);
        let spelled = registered
            .and_then(|(_, item)| item.value["name"].as_str())
            .unwrap_or(name)
            .to_owned();
        if let Some(group) = registered.and_then(|(_, item)| exclusive_group(board, item)) {
            let rivals: Vec<String> = children(board, group)
                .filter_map(|(_, item)| item.value["name"].as_str().map(str::to_owned))
                .collect();
            out.retain(|l| !rivals.iter().any(|r| same(r, l)));
        }
        if !out.iter().any(|l| same(l, &spelled)) {
            out.push(spelled);
        }
    }
    out
}

fn exclusive_group<'b>(board: &'b Board, label: &'b Item) -> Option<&'b str> {
    let parent = label.value["parent"].as_str()?;
    live(board)
        .find(|(id, item)| *id == parent && item.value["exclusive"] == true)
        .map(|(id, _)| id)
}

/// `labels` with `from` replaced by `into` (once, in `from`'s place), or
/// `None` when it does not carry `from`.
pub fn relabel(labels: &[String], from: &str, into: &str) -> Option<Vec<String>> {
    let at = labels.iter().position(|l| l.eq_ignore_ascii_case(from))?;
    let mut out: Vec<String> = Vec::with_capacity(labels.len());
    for (i, l) in labels.iter().enumerate() {
        let l = match i {
            _ if i == at => into,
            _ if l.eq_ignore_ascii_case(from) => continue,
            _ => l.as_str(),
        };
        if !out.iter().any(|o| o.eq_ignore_ascii_case(l)) {
            out.push(l.to_owned());
        }
    }
    Some(out)
}
