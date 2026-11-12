//! The planning audit: every way the plan is weaker than it looks, as
//! warnings. Missing estimates, people past their capacity, chains of
//! blocked work, cycles, slipping dates, dates past their container's, and
//! active projects with no lead or with work outside any milestone. It only
//! informs: nothing here stops a claim, a run or an edit.

use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::Serialize;

use crate::allocation::{Allocation, BlockReason, Outcome};
use crate::assess::{Assessment, Status, compare_tasks};
use crate::graph::Graph;
use crate::index::{Item, Plan};
use crate::notices::days_left_words;
use crate::rubric::missing_line;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A milestone or project past its due date, or at risk.
    Slipping,
    /// Open work that blocks itself, round a loop.
    Cycle,
    /// Someone holds more committed points than their capacity.
    OverAllocated,
    /// Open work held up by a chain of two or more open blockers.
    BlockedChain,
    /// A task or milestone due after the container it is in.
    DueAfterContainer,
    /// An active project with no lead: nothing is allocated in it.
    NoLead,
    /// An active project whose next milestone fails the rubric.
    InvalidMilestone,
    /// Open tasks with no estimate, per container.
    MissingEstimate,
    /// Open tasks in an active project that sit in no milestone.
    Unplanned,
    /// Someone holds committed work and no capacity is set for them.
    NoCapacity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// A date or a person is at risk now.
    Risk,
    /// Missing input that makes the plan less trustworthy.
    Gap,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Warning {
    pub kind: Kind,
    pub severity: Severity,
    /// What it is about: a task, container or person (`none` for work in no
    /// project).
    pub subject: String,
    pub title: String,
    pub project: Option<String>,
    /// One plain line saying what is wrong.
    pub detail: String,
    /// The tasks it concerns, in task order.
    pub tasks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Audit {
    pub today: String,
    /// Risks first, then gaps; by kind within each.
    pub warnings: Vec<Warning>,
    /// How many warnings of each kind.
    pub counts: BTreeMap<String, usize>,
}

/// Inputs the audit reads, worked out once by the caller.
#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub assessments: &'a BTreeMap<String, Assessment>,
    pub allocation: &'a Allocation,
    pub graph: &'a Graph,
}

fn warning(kind: Kind, subject: &Item, detail: String, tasks: Vec<String>) -> Warning {
    Warning {
        kind,
        severity: severity(kind),
        subject: subject.id.clone(),
        title: subject.title.clone(),
        project: if subject.kind == "project" {
            Some(subject.id.clone())
        } else {
            subject.project.clone()
        },
        detail,
        tasks,
    }
}

fn severity(kind: Kind) -> Severity {
    match kind {
        Kind::Slipping | Kind::Cycle | Kind::OverAllocated | Kind::BlockedChain => Severity::Risk,
        _ => Severity::Gap,
    }
}

fn ids(items: &[&Item]) -> Vec<String> {
    let mut items = items.to_vec();
    items.sort_by(|a, b| compare_tasks(a, b));
    items.iter().map(|i| i.id.clone()).collect()
}

fn slipping(plan: &Plan, a: &BTreeMap<String, Assessment>, out: &mut Vec<Warning>) {
    for item in plan.items.values().filter(|i| !i.is_task()) {
        let active = plan
            .project_of(item)
            .is_none_or(|p| plan.is_active_project(p));
        let Some(x) = a.get(&item.id).filter(|_| active) else {
            continue;
        };
        let words = match (x.status, x.days_left) {
            (Status::Overdue | Status::AtRisk, Some(d)) => days_left_words(d),
            _ => continue,
        };
        let open: Vec<&Item> = plan
            .tasks_in(&item.id)
            .into_iter()
            .filter(|t| t.is_open())
            .collect();
        let detail = format!(
            "{} {}: {}/{} done, {words}",
            item.kind,
            if x.status == Status::Overdue {
                "overdue"
            } else {
                "at risk"
            },
            x.progress.completed,
            x.progress.scope
        );
        out.push(warning(Kind::Slipping, item, detail, ids(&open)));
    }
}

fn due_after_container(plan: &Plan, out: &mut Vec<Warning>) {
    for item in plan
        .items
        .values()
        .filter(|i| i.is_open() && i.kind != "project")
    {
        let container = if item.is_task() {
            item.milestone.as_deref().or(item.project.as_deref())
        } else {
            item.project.as_deref()
        };
        let Some(c) = container.and_then(|c| plan.get(c)) else {
            continue;
        };
        if let (Some(due), Some(limit)) = (&item.due, &c.due)
            && due > limit
        {
            let detail = format!("due {due}, after its {} {} is due {limit}", c.kind, c.title);
            out.push(warning(
                Kind::DueAfterContainer,
                item,
                detail,
                vec![item.id.clone()],
            ));
        }
    }
}

fn missing_estimates(plan: &Plan, out: &mut Vec<Warning>) {
    // Work in no container sorts last.
    let mut by_container: BTreeMap<(bool, Option<&str>), Vec<&Item>> = BTreeMap::new();
    for t in plan
        .items
        .values()
        .filter(|t| t.is_task() && t.is_open() && t.estimate.is_none())
    {
        let container = t.milestone.as_deref().or(t.project.as_deref());
        by_container
            .entry((container.is_none(), container))
            .or_default()
            .push(t);
    }
    for ((_, container), tasks) in by_container {
        let n = tasks.len();
        let detail = format!(
            "{n} open task{} with no estimate",
            if n == 1 { "" } else { "s" }
        );
        let w = match container.and_then(|c| plan.get(c)) {
            Some(c) => warning(Kind::MissingEstimate, c, detail, ids(&tasks)),
            None => Warning {
                kind: Kind::MissingEstimate,
                severity: Severity::Gap,
                subject: "none".into(),
                title: "Not in a project".into(),
                project: None,
                detail,
                tasks: ids(&tasks),
            },
        };
        out.push(w);
    }
}

fn people(allocation: &Allocation, out: &mut Vec<Warning>) {
    for load in &allocation.people {
        let (kind, detail) = match load.capacity {
            Some(c) if load.points > c => (
                Kind::OverAllocated,
                format!(
                    "holds {} points of committed work against a capacity of {c}",
                    load.points
                ),
            ),
            None if !load.tasks.is_empty() => (
                Kind::NoCapacity,
                format!(
                    "holds {} committed tasks and has no capacity set",
                    load.tasks.len()
                ),
            ),
            _ => continue,
        };
        out.push(Warning {
            kind,
            severity: severity(kind),
            subject: load.person.clone(),
            title: load.person.clone(),
            project: None,
            detail,
            tasks: load.tasks.clone(),
        });
    }
}

fn projects(plan: &Plan, allocation: &Allocation, out: &mut Vec<Warning>) {
    for p in allocation
        .projects
        .iter()
        .filter(|p| p.outcome == Outcome::Blocked)
    {
        let Some(project) = plan.get(&p.project) else {
            continue;
        };
        match p.block_reason {
            Some(BlockReason::NoLead) => out.push(warning(
                Kind::NoLead,
                project,
                BlockReason::NoLead.words().into(),
                Vec::new(),
            )),
            Some(BlockReason::NextMilestoneInvalid) => {
                let next = p.next_milestone.as_deref().and_then(|m| plan.get(m));
                let detail = format!(
                    "next milestone {} is {}",
                    next.map_or("", |m| m.title.as_str()),
                    missing_line(&p.gaps)
                );
                out.push(warning(
                    Kind::InvalidMilestone,
                    next.unwrap_or(project),
                    detail,
                    Vec::new(),
                ));
            }
            None => {}
        }
    }
    for project in plan
        .of_kind("project")
        .filter(|p| plan.is_active_project(&p.id))
    {
        let loose: Vec<&Item> = plan
            .tasks_in(&project.id)
            .into_iter()
            .filter(|t| t.is_open() && t.milestone.is_none())
            .collect();
        if !loose.is_empty() {
            let detail = format!("{} open tasks in no milestone", loose.len());
            out.push(warning(Kind::Unplanned, project, detail, ids(&loose)));
        }
    }
}

/// Cycles, and chains: each open blocker that is not itself held up and
/// holds work at least two steps down.
fn chains(plan: &Plan, graph: &Graph, out: &mut Vec<Warning>) {
    for cycle in &graph.cycles {
        let Some(first) = cycle.first().and_then(|id| plan.get(id)) else {
            continue;
        };
        let detail = format!("{} open tasks block each other in a loop", cycle.len());
        out.push(warning(Kind::Cycle, first, detail, cycle.clone()));
    }
    let mut blocks: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for e in graph
        .edges
        .iter()
        .filter(|e| !e.resolved && e.kind == crate::graph::EdgeKind::Blocks)
    {
        let open = |id: &str| plan.get(id).is_some_and(Item::is_open);
        if open(&e.from) && open(&e.to) {
            blocks
                .entry(e.from.as_str())
                .or_default()
                .push(e.to.as_str());
        }
    }
    let held: BTreeSet<&str> = blocks.values().flatten().copied().collect();
    for (root, _) in blocks.iter().filter(|(r, _)| !held.contains(*r)) {
        let (mut seen, mut depth, mut level) = (BTreeSet::new(), 0, vec![*root]);
        while !level.is_empty() {
            let next: Vec<&str> = level
                .iter()
                .flat_map(|v| blocks.get(v).into_iter().flatten().copied())
                .filter(|w| seen.insert(*w))
                .collect();
            if !next.is_empty() {
                depth += 1;
            }
            level = next;
        }
        let Some(item) = plan.get(root).filter(|_| depth >= 2) else {
            continue;
        };
        let waiting: Vec<&Item> = seen.iter().filter_map(|id| plan.get(id)).collect();
        let detail = format!("holds up {} open tasks, {depth} deep", waiting.len());
        out.push(warning(Kind::BlockedChain, item, detail, ids(&waiting)));
    }
}

/// Every warning on the board.
pub fn audit(plan: &Plan, inputs: Inputs<'_>) -> Audit {
    let mut warnings = Vec::new();
    slipping(plan, inputs.assessments, &mut warnings);
    chains(plan, inputs.graph, &mut warnings);
    people(inputs.allocation, &mut warnings);
    due_after_container(plan, &mut warnings);
    projects(plan, inputs.allocation, &mut warnings);
    if plan.settings.uses_estimates() {
        missing_estimates(plan, &mut warnings);
    }
    warnings.sort_by_key(|w| (w.severity, w.kind));
    let mut counts = BTreeMap::new();
    for w in &warnings {
        let key = serde_json::to_value(w.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        *counts.entry(key).or_default() += 1;
    }
    Audit {
        today: plan.today.clone(),
        warnings,
        counts,
    }
}

#[cfg(test)]
mod tests;
