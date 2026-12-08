//! The issue half of the plan: initiatives, issues, their place, their
//! relations, their links and their comments.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::notes::{comments, links};
use super::{Count, Have, HaveTask, Plan, Step};
use crate::linear::export::{Export, Issue};
use crate::map::priority_to_local;
use crate::merge::Values;

/// A task's `external` for a Linear issue: what the sync pairs on.
pub fn external(issue_id: &str) -> String {
    format!("linear:{issue_id}")
}

/// The Linear issue id a task's `external` names.
pub fn linear_of(external: &str) -> Option<&str> {
    external.strip_prefix("linear:")
}

/// The id a new task for a Linear issue (or initiative) takes.
pub fn task_id(linear_id: &str) -> String {
    format!("lin-{linear_id}")
}

fn initiative_external(id: &str) -> String {
    format!("linear-initiative:{id}")
}

fn texts(fields: &Values, name: &str) -> Vec<String> {
    fields
        .get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn text<'a>(fields: &'a Values, name: &str) -> Option<&'a str> {
    fields
        .get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Where each Linear thing is (or will be) on the board.
pub(super) struct Ids<'a> {
    have: &'a Have,
    /// Linear issue id → task id, for issues this project takes.
    pub(super) issues: BTreeMap<String, String>,
}

impl Ids<'_> {
    fn container(&self, kind: &str, id: &str) -> Option<String> {
        self.have
            .task_by_external(&format!("linear-{kind}:{id}"))
            .map(|t| t.id.clone())
    }

    pub(super) fn current(&self, task: &str) -> Option<&HaveTask> {
        self.have.tasks.iter().find(|t| t.id == task)
    }

    fn is_container(&self, task: &str) -> bool {
        self.current(task)
            .and_then(|t| text(&t.fields, "external"))
            .is_some_and(|e| e.starts_with("linear-project:") || e.starts_with("linear-milestone:"))
    }
}

pub(super) fn plan(
    export: &Export,
    have: &Have,
    people: &BTreeMap<String, String>,
    out: &mut Plan,
) {
    let initiatives = initiatives(export, have, out);
    let mut ids = Ids {
        have,
        issues: BTreeMap::new(),
    };
    let (mut present, mut planned) = (0, 0);
    for issue in &export.issues {
        let ext = external(&issue.id);
        if let Some(t) = have.task_by_external(&ext) {
            present += 1;
            ids.issues.insert(issue.id.clone(), t.id.clone());
        } else if have.elsewhere.contains(&ext) {
            out.skipped.push(issue.identifier.clone());
        } else {
            planned += 1;
            let id = task_id(&issue.id);
            out.steps.push(Step::Create {
                id: id.clone(),
                params: create_params(issue, &id, &have.key, &export.key, people),
            });
            ids.issues.insert(issue.id.clone(), id);
        }
    }
    out.counts.insert(
        "issues".into(),
        Count {
            linear: export.issues.len(),
            present,
            planned,
        },
    );
    let mut wanted: BTreeMap<String, Values> = BTreeMap::new();
    place(export, &ids, &mut wanted);
    relate(export, &ids, &mut wanted);
    for (project, initiative) in &initiatives {
        if let Some(task) = ids.container("project", project) {
            add_to(&mut wanted, &task, "initiatives", initiative);
        }
    }
    for (task, fields) in wanted {
        let current = ids
            .current(&task)
            .map(|t| t.fields.clone())
            .unwrap_or_default();
        let change = changes(
            &current,
            &fields,
            ids.is_container(text(&current, "parent").unwrap_or("")),
        );
        if !change.is_empty() {
            out.steps.push(Step::Set {
                id: task,
                fields: change,
            });
        }
    }
    links(export, &ids, out);
    comments(export, &ids, people, out);
}

fn create_params(
    issue: &Issue,
    id: &str,
    project_key: &str,
    linear_key: &str,
    people: &BTreeMap<String, String>,
) -> Value {
    let mut labels: Vec<String> = issue.labels.iter().map(|l| l.to_lowercase()).collect();
    labels.sort();
    labels.dedup();
    let handle = |user: &Option<String>| user.as_ref().and_then(|u| people.get(u)).cloned();
    let mut fields = json!({ "external": external(&issue.id) });
    if issue.number > 0 {
        fields["number"] = Value::from(issue.number);
    }
    if !project_key.eq_ignore_ascii_case(linear_key) && !issue.identifier.is_empty() {
        // `DIS-12` still finds the task when the project's key differs.
        fields["movedFrom"] = json!([issue.identifier]);
    }
    for (k, v) in [
        ("estimate", issue.estimate.map(Value::from)),
        ("dueDate", issue.due_date.clone().map(Value::from)),
        ("cycle", issue.cycle.map(Value::from)),
        ("creator", handle(&issue.creator).map(Value::from)),
        ("archivedAt", issue.archived_at.clone().map(Value::from)),
    ] {
        if let Some(v) = v {
            fields[k] = v;
        }
    }
    json!({
        "id": id,
        "cid": id,
        "title": issue.title,
        "body": issue.description,
        "status": issue.state,
        "priority": priority_to_local(issue.priority),
        "labels": labels,
        // As the sync maps it, so the first pass after finds nothing to change.
        "assignee": handle(&issue.assignee).unwrap_or_else(|| "none".into()),
        "fields": fields,
    })
}

/// Linear's initiatives as `initiative` tasks; answers project id to the
/// initiative's task id.
fn initiatives(export: &Export, have: &Have, out: &mut Plan) -> Vec<(String, String)> {
    let mut of_projects = Vec::new();
    let (mut present, mut planned) = (0, 0);
    for i in &export.initiatives {
        let ext = initiative_external(&i.id);
        let id = if let Some(t) = have.task_by_external(&ext) {
            present += 1;
            t.id.clone()
        } else {
            planned += 1;
            let id = task_id(&format!("initiative-{}", i.id));
            out.steps.push(Step::Create {
                id: id.clone(),
                params: json!({
                    "id": id, "cid": id, "kind": "initiative", "title": i.name,
                    "body": i.description.clone().unwrap_or_default(),
                    "fields": { "external": ext },
                }),
            });
            id
        };
        of_projects.extend(i.projects.iter().map(|p| (p.clone(), id.clone())));
    }
    out.counts.insert(
        "initiatives".into(),
        Count {
            linear: export.initiatives.len(),
            present,
            planned,
        },
    );
    of_projects
}

fn add_to(wanted: &mut BTreeMap<String, Values>, task: &str, field: &str, value: &str) {
    let fields = wanted.entry(task.to_owned()).or_default();
    let list = fields.entry(field.to_owned()).or_insert_with(|| json!([]));
    if let Some(a) = list.as_array_mut()
        && !a.iter().any(|v| v == value)
    {
        a.push(Value::from(value));
    }
}

/// Each issue's place: its milestone, and its parent issue or else its
/// project (as the sync's container mapping does).
fn place(export: &Export, ids: &Ids<'_>, wanted: &mut BTreeMap<String, Values>) {
    for issue in &export.issues {
        let Some(task) = ids.issues.get(&issue.id) else {
            continue;
        };
        let milestone = issue
            .milestone
            .as_ref()
            .and_then(|m| ids.container("milestone", m));
        let parent = match (&issue.parent, &milestone) {
            (Some(p), _) => ids.issues.get(p).cloned(),
            (None, Some(_)) => None,
            (None, None) => issue
                .project
                .as_ref()
                .and_then(|p| ids.container("project", p)),
        };
        let fields = wanted.entry(task.clone()).or_default();
        if let Some(m) = milestone {
            fields.insert("milestone".into(), Value::from(m));
        }
        if let Some(p) = parent {
            fields.insert("parent".into(), Value::from(p));
        }
    }
}

/// Relations: `blocks` makes the other issue `blockedBy` this one,
/// `related` goes both ways, `duplicate` makes this a `duplicateOf`.
fn relate(export: &Export, ids: &Ids<'_>, wanted: &mut BTreeMap<String, Values>) {
    for issue in &export.issues {
        let Some(task) = ids.issues.get(&issue.id) else {
            continue;
        };
        for r in &issue.relations {
            let Some(other) = ids.issues.get(&r.issue) else {
                continue;
            };
            match r.kind.as_str() {
                "blocks" => add_to(wanted, other, "blockedBy", task),
                "related" => {
                    add_to(wanted, task, "relatedTo", other);
                    add_to(wanted, other, "relatedTo", task);
                }
                "duplicate" => {
                    wanted
                        .entry(task.clone())
                        .or_default()
                        .insert("duplicateOf".into(), Value::from(other.as_str()));
                }
                _ => {}
            }
        }
    }
}

/// What to set so a task holds `want`: lists gain what they lack (what is
/// there stays); a parent is set when there is none or it is a project or
/// milestone; a milestone or duplicate when it differs.
fn changes(current: &Values, want: &Values, parent_is_container: bool) -> Values {
    let mut out = Values::new();
    for (field, value) in want {
        match field.as_str() {
            "blockedBy" | "relatedTo" | "initiatives" => {
                let mut list = texts(current, field);
                let before = list.len();
                for v in value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if !list.iter().any(|l| l == v) {
                        list.push(v.to_owned());
                    }
                }
                if list.len() != before {
                    out.insert(field.clone(), json!(list));
                }
            }
            "parent" => {
                let now = text(current, "parent");
                if now != value.as_str() && (now.is_none() || parent_is_container) {
                    out.insert(field.clone(), value.clone());
                }
            }
            _ => {
                if current.get(field) != Some(value) {
                    out.insert(field.clone(), value.clone());
                }
            }
        }
    }
    out
}
