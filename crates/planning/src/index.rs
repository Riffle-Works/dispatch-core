//! The board as planning reads it: every live task with the containers above
//! it, found through `parent` (initiative → project → milestone → task →
//! sub-task). The nearest container of each kind wins. The legacy
//! `milestone` field is never read: a task's milestone is the milestone
//! above it.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use home::Board;
use home::model::StatusModel;
use serde_json::Value;

use crate::dates;
use crate::settings::Settings;

/// One task, container or not, with what planning needs of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    /// `task`, `milestone`, `project` or `initiative`.
    pub kind: String,
    pub status: String,
    /// The status's workflow type (`backlog`, `unstarted`, `started`, …).
    pub state: String,
    pub priority: String,
    /// Who it is assigned to; `None` for nobody. A project's is its lead.
    pub assignee: Option<String>,
    pub estimate: Option<f64>,
    /// `startDate` and `dueDate` as calendar days.
    pub start: Option<String>,
    pub due: Option<String>,
    pub created: String,
    pub updated: String,
    pub body: String,
    pub parent: Option<String>,
    pub blocked_by: Vec<String>,
    /// A project's initiatives besides the one above it.
    pub initiatives: Vec<String>,
    pub sort_order: Option<f64>,
    /// The nearest containers above it (never itself).
    pub milestone: Option<String>,
    pub project: Option<String>,
    pub initiative: Option<String>,
}

impl Item {
    pub fn is_task(&self) -> bool {
        self.kind == "task"
    }

    pub fn is_open(&self) -> bool {
        !matches!(self.state.as_str(), "completed" | "canceled")
    }

    /// Promised work: in an unstarted or started status.
    pub fn is_committed(&self) -> bool {
        matches!(self.state.as_str(), "unstarted" | "started")
    }
}

/// Everything planning evaluates, as of one moment.
#[derive(Debug, Clone)]
pub struct Plan {
    pub items: BTreeMap<String, Item>,
    pub settings: Settings,
    /// The calendar day the plan is for.
    pub today: String,
    pub now_ms: i64,
}

fn text(task: &home::Task, field: &str) -> String {
    task.value(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn texts(task: &home::Task, field: &str) -> Vec<String> {
    task.value(field)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn set(task: &home::Task, field: &str) -> bool {
    task.value(field).is_some_and(|v| !v.is_null())
}

impl Plan {
    /// The plan of `board` on `today`: live, not archived tasks only.
    pub fn new(
        board: &Board,
        model: &StatusModel,
        settings: Settings,
        today: String,
        now_ms: i64,
    ) -> Plan {
        let mut items: BTreeMap<String, Item> = board
            .tasks
            .iter()
            .filter(|(_, t)| !t.removed && !set(t, "archivedAt"))
            .map(|(id, t)| {
                let status = text(t, "status");
                let assignee = Some(text(t, "assignee")).filter(|a| !a.is_empty() && a != "none");
                let item = Item {
                    id: id.clone(),
                    title: text(t, "title"),
                    kind: Some(text(t, "kind"))
                        .filter(|k| !k.is_empty())
                        .unwrap_or_else(|| "task".into()),
                    state: model.kind_of(&status).to_owned(),
                    status,
                    priority: Some(text(t, "priority"))
                        .filter(|p| !p.is_empty())
                        .unwrap_or_else(|| "none".into()),
                    assignee,
                    estimate: t.value("estimate").and_then(Value::as_f64),
                    start: dates::day(&text(t, "startDate")),
                    due: dates::day(&text(t, "dueDate")),
                    created: text(t, "created"),
                    updated: text(t, "updated"),
                    body: text(t, "body"),
                    parent: Some(text(t, "parent")).filter(|p| !p.is_empty()),
                    blocked_by: texts(t, "blockedBy"),
                    initiatives: texts(t, "initiatives"),
                    sort_order: t.value("sortOrder").and_then(Value::as_f64),
                    milestone: None,
                    project: None,
                    initiative: None,
                };
                (id.clone(), item)
            })
            .collect();
        let above: Vec<(String, [Option<String>; 3])> = items
            .keys()
            .map(|id| (id.clone(), containers_above(&items, id)))
            .collect();
        for (id, [milestone, project, initiative]) in above {
            if let Some(item) = items.get_mut(&id) {
                item.milestone = milestone;
                item.project = project;
                item.initiative = initiative;
            }
        }
        Plan {
            items,
            settings,
            today,
            now_ms,
        }
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.items.get(id)
    }

    /// Items of `kind`, in id order.
    pub fn of_kind<'p>(&'p self, kind: &'p str) -> impl Iterator<Item = &'p Item> + 'p {
        self.items.values().filter(move |i| i.kind == kind)
    }

    /// Plain tasks (sub-tasks included) inside the container `id`.
    pub fn tasks_in(&self, id: &str) -> Vec<&Item> {
        self.items
            .values()
            .filter(|i| i.is_task())
            .filter(|i| {
                [&i.milestone, &i.project, &i.initiative]
                    .iter()
                    .any(|c| c.as_deref() == Some(id))
            })
            .collect()
    }

    /// A project's milestones in date order (undated last), then sort
    /// order, created and id: the order "next milestone" walks.
    pub fn milestones_of(&self, project: &str) -> Vec<&Item> {
        let mut list: Vec<&Item> = self
            .of_kind("milestone")
            .filter(|m| m.project.as_deref() == Some(project))
            .collect();
        list.sort_by(|a, b| {
            undated_last(a.due.as_deref(), b.due.as_deref())
                .then_with(|| by_sort_order(a, b))
                .then_with(|| a.created.cmp(&b.created))
                .then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    /// The project an item counts toward: its own id for a project.
    pub fn project_of<'p>(&'p self, item: &'p Item) -> Option<&'p str> {
        if item.kind == "project" {
            Some(&item.id)
        } else {
            item.project.as_deref()
        }
    }

    /// Whether the project is in a status the settings call active.
    pub fn is_active_project(&self, id: &str) -> bool {
        self.get(id).is_some_and(|p| {
            self.settings
                .tuning
                .active_project_statuses
                .contains(&p.state)
        })
    }

    /// Whether the open blockers of `item` still hold it back.
    pub fn open_blockers<'p>(&'p self, item: &'p Item) -> Vec<&'p Item> {
        item.blocked_by
            .iter()
            .filter_map(|b| self.get(b))
            .filter(|b| b.is_open())
            .collect()
    }

    /// Who is named anywhere: assignees and anyone with a capacity.
    pub fn people(&self) -> BTreeSet<String> {
        self.items
            .values()
            .filter_map(|i| i.assignee.clone())
            .chain(self.settings.capacity.keys().cloned())
            .collect()
    }
}

/// The nearest milestone, project and initiative above `id`, walking
/// `parent` until it leaves the board or loops.
fn containers_above(items: &BTreeMap<String, Item>, id: &str) -> [Option<String>; 3] {
    let mut found: [Option<String>; 3] = [None, None, None];
    let mut seen = BTreeSet::from([id]);
    let mut cursor = items.get(id).and_then(|i| i.parent.as_deref());
    while let Some(next) = cursor {
        if !seen.insert(next) {
            break;
        }
        let Some(item) = items.get(next) else { break };
        let slot = match item.kind.as_str() {
            "milestone" => Some(0),
            "project" => Some(1),
            "initiative" => Some(2),
            _ => None,
        };
        if let Some(slot) = slot
            && found[slot].is_none()
        {
            found[slot] = Some(next.to_owned());
        }
        cursor = item.parent.as_deref();
    }
    // A project names its initiatives too; the first one known counts.
    if found[2].is_none() && found[1].is_none() {
        if let Some(item) = items.get(id).filter(|i| i.kind == "project") {
            found[2] = item
                .initiatives
                .iter()
                .find(|i| items.get(*i).is_some_and(|x| x.kind == "initiative"))
                .cloned();
        }
    } else if found[2].is_none()
        && let Some(project) = found[1].as_ref().and_then(|p| items.get(p))
    {
        found[2] = project
            .initiatives
            .iter()
            .find(|i| items.get(*i).is_some_and(|x| x.kind == "initiative"))
            .cloned();
    }
    found
}

/// Days as `YYYY-MM-DD` sort as text; `None` goes last.
pub fn undated_last(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => a.cmp(b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Manual order, unset last.
pub fn by_sort_order(a: &Item, b: &Item) -> Ordering {
    match (a.sort_order, b.sort_order) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Priority as a rank: urgent first, none last.
pub fn priority_rank(priority: &str) -> usize {
    ["urgent", "high", "medium", "low"]
        .iter()
        .position(|p| *p == priority)
        .unwrap_or(4)
}

/// A count as a float, exactly (counts here are far below `u32::MAX`).
pub fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}
