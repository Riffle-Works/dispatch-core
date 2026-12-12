//! The cutover import (N1), decided from values: given everything read
//! from a Linear team ([`Export`]) and what the board already holds
//! ([`Have`]), the steps that bring the rest over, in the order they must
//! run. Every step is keyed to what Linear calls the thing (ids made from
//! Linear's), and nothing the board already holds is planned again, so
//! running the plan twice makes nothing the second time.
//!
//! Issues are created with their Linear `number` (decision 5) and their
//! `external` link, so the sync pairs them afterwards and never copies an
//! issue twice; an issue another project on this core already links is
//! left to that project. Comments stay outside text: they become the same
//! fenced comment records the sync writes, with their author, time,
//! thread and reactions as data.

mod documents;
mod issues;
mod notes;
mod people;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::export::Export;
use crate::merge::Values;

pub use documents::{DocLine, origin_of};
use people::people;

/// A status as `project.statuses.set` takes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One of the project's people.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HavePerson {
    pub handle: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub linear: Option<String>,
}

/// One registered label or group.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HaveLabel {
    pub id: String,
    pub name: String,
    /// The group's id.
    pub parent: Option<String>,
    pub group: bool,
}

/// A live task: its id and fields.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HaveTask {
    pub id: String,
    pub fields: Values,
    /// The `external` of each comment record it holds.
    pub comments: BTreeSet<String>,
}

/// A team doc: its id and where it came from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HaveDoc {
    pub id: String,
    pub origin: Option<String>,
}

/// What the board already holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Have {
    /// The project's key, such as `DIS`.
    pub key: String,
    pub statuses: Vec<Status>,
    pub people: Vec<HavePerson>,
    pub labels: Vec<HaveLabel>,
    /// Cycle numbers.
    pub cycles: BTreeSet<u64>,
    pub tasks: Vec<HaveTask>,
    /// `external` values another project on this core links.
    pub elsewhere: BTreeSet<String>,
    /// The team docs.
    pub docs: Vec<HaveDoc>,
}

impl Have {
    pub(crate) fn task_by_external(&self, external: &str) -> Option<&HaveTask> {
        self.tasks
            .iter()
            .find(|t| t.fields.get("external").and_then(Value::as_str) == Some(external))
    }
}

/// One thing to do, through the core method named.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(tag = "step", rename_all = "camelCase")]
pub enum Step {
    /// `project.statuses.set` with these, in order.
    Statuses { statuses: Vec<Status> },
    /// `person.invite`, or `person.set` when `exists`.
    Person {
        handle: String,
        exists: bool,
        params: Value,
    },
    /// `label.create`.
    Label { params: Value },
    /// A `cycle` collection item (no method makes one with a number).
    Cycle { id: String, value: Value },
    /// `task.create`.
    Create { id: String, params: Value },
    /// `task.set` of these fields.
    Set { id: String, fields: Values },
    /// `task.link`.
    Link {
        id: String,
        url: String,
        title: String,
    },
    /// A fenced comment record on the task, as the sync appends one.
    Comment { id: String, entry: Value },
    /// `doc.create` of a team doc from the Linear document `id`, under the
    /// doc made from the document `parent`, linked as context to `links`.
    Doc {
        id: String,
        title: String,
        body: String,
        parent: Option<String>,
        links: Vec<String>,
    },
}

/// The steps, and how each kind compares with Linear.
#[derive(Debug, Clone, PartialEq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub steps: Vec<Step>,
    /// Handle to Linear user id, for the connection's people mapping.
    pub people: BTreeMap<String, String>,
    /// Per kind: how many Linear has, and how many this plan or the board
    /// already accounts for.
    pub counts: BTreeMap<String, Count>,
    /// Issues left to another project, by key.
    pub skipped: Vec<String>,
    /// Every Linear document, parents first, and whether it is here.
    pub documents: Vec<DocLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Count {
    /// In Linear.
    pub linear: usize,
    /// Already on the board.
    pub present: usize,
    /// Planned now.
    pub planned: usize,
}

impl Plan {
    fn count(&mut self, kind: &str, linear: usize, present: usize, planned: usize) {
        self.counts.insert(
            kind.into(),
            Count {
                linear,
                present,
                planned,
            },
        );
    }
}

/// Everything still to bring from `export` onto a board that holds `have`.
pub fn plan(export: &Export, have: &Have) -> Plan {
    let mut out = Plan::default();
    statuses(export, have, &mut out);
    let handles = people(export, have, &mut out);
    labels(export, have, &mut out);
    cycles(export, have, &mut out);
    issues::plan(export, have, &handles, &mut out);
    documents::plan(export, have, &mut out);
    out
}

/// Linear's states in its order, then any status the board has that
/// Linear lacks (a task may be in it), when that differs from now.
fn statuses(export: &Export, have: &Have, out: &mut Plan) {
    let mut want: Vec<Status> = export
        .states
        .iter()
        .map(|s| Status {
            name: s.name.clone(),
            kind: s.kind.clone(),
            color: s.color.clone(),
            description: s.description.clone(),
        })
        .collect();
    for s in &have.statuses {
        if !want.iter().any(|w| w.name.eq_ignore_ascii_case(&s.name)) {
            want.push(s.clone());
        }
    }
    let present = export
        .states
        .iter()
        .filter(|s| have.statuses.iter().any(|h| h.name == s.name))
        .count();
    let change = !export.states.is_empty() && want != have.statuses;
    out.count(
        "statuses",
        export.states.len(),
        present,
        if change {
            export.states.len() - present
        } else {
            0
        },
    );
    if change {
        out.steps.push(Step::Statuses { statuses: want });
    }
}

/// Groups first, then labels: a Linear label matches a registered one by
/// name (any case) in the same group.
fn labels(export: &Export, have: &Have, out: &mut Plan) {
    let mut local: BTreeMap<String, String> = BTreeMap::new(); // Linear id → local id
    let (mut present, mut planned) = (0, 0);
    let ordered = export
        .labels
        .iter()
        .filter(|l| l.is_group)
        .chain(export.labels.iter().filter(|l| !l.is_group));
    for l in ordered {
        let parent = l.parent.as_ref().and_then(|p| local.get(p)).cloned();
        let found = have.labels.iter().find(|h| {
            h.group == l.is_group && h.parent == parent && h.name.eq_ignore_ascii_case(&l.name)
        });
        let id = if let Some(h) = found {
            present += 1;
            h.id.clone()
        } else {
            planned += 1;
            let id = export.label_of(&l.id);
            let mut params = json!({ "id": id, "name": l.name });
            if l.is_group {
                // A Linear group lets an issue carry one of its labels.
                params["group"] = Value::Bool(true);
                params["exclusive"] = Value::Bool(true);
            }
            for (k, v) in [
                ("color", &l.color),
                ("description", &l.description),
                ("parent", &parent),
            ] {
                if let Some(v) = v {
                    params[k] = Value::from(v.as_str());
                }
            }
            out.steps.push(Step::Label { params });
            id
        };
        local.insert(l.id.clone(), id);
    }
    out.count("labels", export.labels.len(), present, planned);
}

/// The day part of an RFC 3339 time.
fn day(at: &str) -> Option<&str> {
    at.get(..10).filter(|d| home::cycles::day(d).is_some())
}

/// Cycles by number. Linear's `endsAt` is the instant the cycle ends, so a
/// cycle ending at midnight ends on the day before.
fn cycles(export: &Export, have: &Have, out: &mut Plan) {
    let (mut present, mut planned) = (0, 0);
    for c in &export.cycles {
        if have.cycles.contains(&c.number) {
            present += 1;
            continue;
        }
        let (Some(start), Some(end_day)) = (day(&c.starts_at), day(&c.ends_at)) else {
            continue;
        };
        let mut end = home::cycles::day(end_day).unwrap_or(home::cycles::Date::MIN);
        if c.ends_at
            .get(10..)
            .is_some_and(|t| t.starts_with("T00:00:00"))
            && end_day > start
        {
            end -= home::cycles::Duration::DAY;
        }
        let mut value = json!({
            "number": c.number,
            "start": start,
            "end": home::cycles::iso(end),
            "closed": c.completed_at.is_some(),
        });
        for (k, v) in [("name", &c.name), ("description", &c.description)] {
            if let Some(v) = v {
                value[k] = Value::from(v.as_str());
            }
        }
        planned += 1;
        out.steps.push(Step::Cycle {
            id: home::cycles::id_of(c.number),
            value,
        });
    }
    out.count("cycles", export.cycles.len(), present, planned);
}

/// The issue key a pasted Linear link or key names: `DIS-123` from
/// `https://linear.app/acme/issue/DIS-123/some-title`, or from `DIS-123`.
pub fn key_in(text: &str) -> Option<String> {
    let text = text.trim();
    let candidate = match text.split_once("linear.app/") {
        Some((_, path)) => {
            let mut parts = path.split(['/', '?', '#']);
            let _workspace = parts.next()?;
            (parts.next()? == "issue").then_some(())?;
            parts.next()?
        }
        None => text,
    };
    let (key, number) = home::model::keys::parse_key(candidate)?;
    Some(home::model::keys::format_key(&key, number))
}
