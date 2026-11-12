//! The allocation: which unassigned tasks go to which project lead, and how
//! full each person's week is against their capacity. Ported from the old
//! `allocation.ts`; capacity is new. Planning again after the actions are
//! applied yields none.
//!
//! Each active project with a lead gets its next milestone's open,
//! unassigned, non-triage tasks, in task order; a backlog task also moves to
//! the project's ready status. A project with no lead, or whose next
//! milestone fails the rubric, is blocked and never skips ahead. Capacity
//! never stops an action: one that takes its lead past capacity says so.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;

use crate::assess::{Assessment, compare_tasks, next_milestone};
use crate::index::{Item, Plan};
use crate::order::projects_in_order;
use crate::rubric::Gap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The project is not in an active status; left alone quietly.
    Inactive,
    Blocked,
    NoOpenMilestone,
    Allocate,
    NothingToDo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    NoLead,
    NextMilestoneInvalid,
}

impl BlockReason {
    pub fn words(self) -> &'static str {
        match self {
            BlockReason::NoLead => "no project lead, so nothing is being assigned",
            BlockReason::NextMilestoneInvalid => "the next milestone is missing required details",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    AlreadyAssigned,
    Triage,
}

/// A task given to a lead.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub task: String,
    pub title: String,
    pub project: String,
    pub milestone: String,
    pub assignee: String,
    pub from_status: String,
    /// The ready status a backlog task moves to; `None` keeps its status.
    pub to_status: Option<String>,
    pub estimate: Option<f64>,
    /// This task takes the assignee past their capacity.
    pub over_capacity: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Skip {
    pub task: String,
    pub reason: SkipReason,
}

/// One project's verdict.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPlan {
    pub project: String,
    pub title: String,
    pub outcome: Outcome,
    pub next_milestone: Option<String>,
    pub block_reason: Option<BlockReason>,
    /// The next milestone's rubric gaps, when they block it.
    pub gaps: Vec<Gap>,
    pub actions: Vec<Action>,
    pub skipped: Vec<Skip>,
}

/// One person's week: what they hold against what they can take on.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Load {
    pub person: String,
    /// Points per week; `None` when nobody set one.
    pub capacity: Option<f64>,
    /// Estimated points of the committed (unstarted or started) tasks they
    /// hold now.
    pub points: f64,
    /// `points` plus what this allocation would give them.
    pub planned: f64,
    /// Their committed tasks, in task order.
    pub tasks: Vec<String>,
    /// Committed tasks with no estimate.
    pub unestimated: usize,
    /// `planned` is past `capacity`.
    pub over: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub actions: usize,
    pub blocked_projects: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Allocation {
    pub today: String,
    /// Projects in timeline order.
    pub projects: Vec<ProjectPlan>,
    /// Everyone holding committed work or with a capacity, by name.
    pub people: Vec<Load>,
    pub totals: Totals,
}

/// Each person's current committed load.
pub fn loads(plan: &Plan) -> BTreeMap<String, Load> {
    let mut people: BTreeMap<String, Load> = plan
        .people()
        .into_iter()
        .map(|person| {
            let load = Load {
                capacity: plan.settings.capacity_of(&person),
                person: person.clone(),
                points: 0.0,
                planned: 0.0,
                tasks: Vec::new(),
                unestimated: 0,
                over: false,
            };
            (person, load)
        })
        .collect();
    let mut held: Vec<&Item> = plan
        .items
        .values()
        .filter(|i| i.is_task() && i.is_committed() && i.assignee.is_some())
        .collect();
    held.sort_by(|a, b| compare_tasks(a, b));
    for task in held {
        let Some(load) = task.assignee.as_ref().and_then(|a| people.get_mut(a)) else {
            continue;
        };
        load.tasks.push(task.id.clone());
        match task.estimate {
            Some(points) => load.points += points,
            None => load.unestimated += 1,
        }
    }
    people.retain(|_, l| l.capacity.is_some() || !l.tasks.is_empty());
    for load in people.values_mut() {
        load.planned = load.points;
        load.over = load.capacity.is_some_and(|c| load.points > c);
    }
    people
}

/// The ready status a backlog task moves to.
#[derive(Debug, Clone, Copy)]
pub struct Ready<'a>(pub &'a str);

fn plan_project(
    plan: &Plan,
    assessments: &BTreeMap<String, Assessment>,
    project: &Item,
    ready: &Ready<'_>,
    people: &mut BTreeMap<String, Load>,
) -> ProjectPlan {
    let next = next_milestone(plan, &project.id, assessments);
    let mut out = ProjectPlan {
        project: project.id.clone(),
        title: project.title.clone(),
        outcome: Outcome::NothingToDo,
        next_milestone: next.clone(),
        block_reason: None,
        gaps: Vec::new(),
        actions: Vec::new(),
        skipped: Vec::new(),
    };
    if !plan.is_active_project(&project.id) {
        out.outcome = Outcome::Inactive;
        return out;
    }
    let Some(lead) = project.assignee.clone() else {
        out.outcome = Outcome::Blocked;
        out.block_reason = Some(BlockReason::NoLead);
        return out;
    };
    let Some(next) = next else {
        out.outcome = Outcome::NoOpenMilestone;
        return out;
    };
    let rubric = assessments.get(&next).and_then(|a| a.rubric.clone());
    if let Some(r) = rubric.filter(|r| !r.valid) {
        out.outcome = Outcome::Blocked;
        out.block_reason = Some(BlockReason::NextMilestoneInvalid);
        out.gaps = r.gaps;
        return out;
    }
    let mut open: Vec<&Item> = plan
        .tasks_in(&next)
        .into_iter()
        .filter(|t| t.is_open())
        .collect();
    open.sort_by(|a, b| compare_tasks(a, b));
    for task in open {
        if task.assignee.is_some() {
            out.skipped.push(Skip {
                task: task.id.clone(),
                reason: SkipReason::AlreadyAssigned,
            });
            continue;
        }
        if task.state == "triage" {
            out.skipped.push(Skip {
                task: task.id.clone(),
                reason: SkipReason::Triage,
            });
            continue;
        }
        let held = people.entry(lead.clone()).or_insert_with(|| Load {
            person: lead.clone(),
            capacity: plan.settings.capacity_of(&lead),
            points: 0.0,
            planned: 0.0,
            tasks: Vec::new(),
            unestimated: 0,
            over: false,
        });
        held.planned += task.estimate.unwrap_or(0.0);
        let over_capacity = held.capacity.is_some_and(|c| held.planned > c);
        held.over |= over_capacity;
        out.actions.push(Action {
            task: task.id.clone(),
            title: task.title.clone(),
            project: project.id.clone(),
            milestone: next.clone(),
            assignee: lead.clone(),
            from_status: task.status.clone(),
            to_status: (task.state == "backlog").then(|| ready.0.to_owned()),
            estimate: task.estimate,
            over_capacity,
        });
    }
    out.outcome = if out.actions.is_empty() {
        Outcome::NothingToDo
    } else {
        Outcome::Allocate
    };
    out
}

/// Plan the allocation for every project, in timeline order.
pub fn allocate(
    plan: &Plan,
    assessments: &BTreeMap<String, Assessment>,
    ready: &Ready<'_>,
) -> Allocation {
    let mut people = loads(plan);
    let projects: Vec<ProjectPlan> = projects_in_order(plan)
        .into_iter()
        .map(|p| plan_project(plan, assessments, p, ready, &mut people))
        .collect();
    let totals = Totals {
        actions: projects.iter().map(|p| p.actions.len()).sum(),
        blocked_projects: projects
            .iter()
            .filter(|p| p.outcome == Outcome::Blocked)
            .count(),
        skipped: projects.iter().map(|p| p.skipped.len()).sum(),
    };
    Allocation {
        today: plan.today.clone(),
        projects,
        people: people.into_values().collect(),
        totals,
    }
}

/// The comment left on each task the allocation assigns.
pub fn comment(project: &str, milestone: &str, due: Option<&str>) -> String {
    let due = due.map_or_else(String::new, |d| {
        format!(", due {}", crate::dates::display(d))
    });
    format!(
        "Assigned by the allocation: you lead {project} and this is in its next milestone \
         {milestone}{due}."
    )
}

#[cfg(test)]
mod tests;
