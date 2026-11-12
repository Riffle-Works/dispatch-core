//! The timeline: a window around today, one lane per open project grouped by
//! initiative, one bar per milestone, a span per task, and banners that make
//! missing inputs loud. A bar starts at the previous dated milestone's date,
//! else the project's start, else the window's, never after its end. Ported
//! from the old `buildTimelineView`; milestones in no project get a lane of
//! their own.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;

use crate::allocation::{Allocation, BlockReason, Outcome};
use crate::assess::{Assessment, Risk, Status, compare_tasks};
use crate::dates;
use crate::index::{Item, Plan, by_sort_order, undated_last};
use crate::order::groups;
use crate::progress::Progress;
use crate::rubric::Rubric;

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Span {
    pub id: String,
    pub title: String,
    pub status: String,
    pub state: String,
    pub assignee: Option<String>,
    /// Its own `startDate` and `dueDate`.
    pub start: Option<String>,
    pub end: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Bar {
    pub milestone: String,
    pub title: String,
    pub start: String,
    /// Its due date; `None` for an undated milestone.
    pub end: Option<String>,
    pub status: Status,
    pub reasons: Vec<Risk>,
    pub days_left: Option<i64>,
    pub progress: Progress,
    pub rubric: Option<Rubric>,
    pub is_next: bool,
    pub weight: Option<f64>,
    /// Its tasks, in task order.
    pub tasks: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Lane {
    /// `None` for milestones in no project.
    pub project: Option<String>,
    pub title: String,
    pub lead: Option<String>,
    pub priority: String,
    pub status: Option<String>,
    pub active: bool,
    pub start: Option<String>,
    pub end: Option<String>,
    pub bars: Vec<Bar>,
    pub undated: Vec<Bar>,
    /// Open tasks in the project that sit in no milestone.
    pub unplanned: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub initiative: Option<String>,
    pub title: String,
    pub lanes: Vec<Lane>,
}

/// Missing inputs, for active projects only.
#[derive(Debug, Clone, PartialEq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Banners {
    pub projects_without_lead: Vec<String>,
    pub milestones_without_date: Vec<String>,
    /// Open tasks in no milestone, across projects.
    pub unplanned: usize,
    pub blocked_projects: Vec<BlockedProject>,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct BlockedProject {
    pub project: String,
    pub reason: BlockReason,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Timeline {
    pub today: String,
    pub window_start: String,
    pub window_end: String,
    pub groups: Vec<Group>,
    pub banners: Banners,
}

fn spans(plan: &Plan, milestone: &str) -> Vec<Span> {
    let mut tasks = plan.tasks_in(milestone);
    tasks.sort_by(|a, b| compare_tasks(a, b));
    tasks
        .into_iter()
        .map(|t| Span {
            id: t.id.clone(),
            title: t.title.clone(),
            status: t.status.clone(),
            state: t.state.clone(),
            assignee: t.assignee.clone(),
            start: t.start.clone(),
            end: t.due.clone(),
        })
        .collect()
}

fn bar(plan: &Plan, a: Option<&Assessment>, m: &Item, start: &str) -> Bar {
    let start = match &m.due {
        Some(end) if start > end.as_str() => end.clone(),
        _ => start.to_owned(),
    };
    Bar {
        milestone: m.id.clone(),
        title: m.title.clone(),
        start,
        end: m.due.clone(),
        status: a.map_or(Status::Empty, |a| a.status),
        reasons: a.map(|a| a.reasons.clone()).unwrap_or_default(),
        days_left: a.and_then(|a| a.days_left),
        progress: a.map(|a| a.progress).unwrap_or_default(),
        rubric: a.and_then(|a| a.rubric.clone()),
        is_next: a.is_some_and(|a| a.is_next),
        weight: plan.settings.weights.get(&m.id).copied(),
        tasks: spans(plan, &m.id),
    }
}

struct Ctx<'a> {
    plan: &'a Plan,
    assessments: &'a BTreeMap<String, Assessment>,
    window_start: String,
    banners: Banners,
}

impl Ctx<'_> {
    fn lane(&mut self, project: Option<&Item>, milestones: &[&Item], active: bool) -> Lane {
        let start = project.and_then(|p| p.start.clone());
        let (mut bars, mut undated) = (Vec::new(), Vec::new());
        let mut previous: Option<String> = None;
        for m in milestones {
            let a = self.assessments.get(&m.id);
            let from = previous
                .clone()
                .or_else(|| start.clone())
                .unwrap_or_else(|| self.window_start.clone());
            if m.due.is_some() {
                bars.push(bar(self.plan, a, m, &from));
                previous.clone_from(&m.due);
            } else {
                let from = start.clone().unwrap_or_else(|| self.window_start.clone());
                undated.push(bar(self.plan, a, m, &from));
                if active {
                    self.banners.milestones_without_date.push(m.id.clone());
                }
            }
        }
        let mut unplanned: Vec<&Item> = project.map_or_else(Vec::new, |p| {
            self.plan
                .tasks_in(&p.id)
                .into_iter()
                .filter(|t| t.is_open() && t.milestone.is_none())
                .collect()
        });
        unplanned.sort_by(|a, b| compare_tasks(a, b));
        if let Some(p) = project.filter(|_| active) {
            self.banners.unplanned += unplanned.len();
            if p.assignee.is_none() {
                self.banners.projects_without_lead.push(p.id.clone());
            }
        }
        Lane {
            project: project.map(|p| p.id.clone()),
            title: project.map_or_else(|| "No project".into(), |p| p.title.clone()),
            lead: project.and_then(|p| p.assignee.clone()),
            priority: project.map_or_else(|| "none".into(), |p| p.priority.clone()),
            status: project.map(|p| p.status.clone()),
            active,
            start,
            end: project.and_then(|p| p.due.clone()),
            bars,
            undated,
            unplanned: unplanned.iter().map(|t| t.id.clone()).collect(),
        }
    }
}

/// The timeline as of the plan's day.
pub fn timeline(
    plan: &Plan,
    assessments: &BTreeMap<String, Assessment>,
    allocation: &Allocation,
) -> Timeline {
    let t = &plan.settings.tuning;
    let window_start = dates::add(&plan.today, -t.timeline_days_back).unwrap_or_default();
    let window_end = dates::add(&plan.today, t.timeline_days_ahead).unwrap_or_default();
    let mut ctx = Ctx {
        plan,
        assessments,
        window_start: window_start.clone(),
        banners: Banners::default(),
    };
    let mut out = Vec::new();
    for (initiative, projects) in groups(plan) {
        let lanes: Vec<Lane> = projects
            .into_iter()
            .filter(|p| p.is_open())
            .map(|p| {
                let active = plan.is_active_project(&p.id);
                ctx.lane(Some(p), &plan.milestones_of(&p.id), active)
            })
            .collect();
        if !lanes.is_empty() {
            out.push(Group {
                initiative: initiative.map(|i| i.id.clone()),
                title: initiative.map_or_else(|| "No initiative".into(), |i| i.title.clone()),
                lanes,
            });
        }
    }
    let mut orphans: Vec<&Item> = plan
        .of_kind("milestone")
        .filter(|m| m.project.is_none())
        .collect();
    orphans.sort_by(|a, b| {
        undated_last(a.due.as_deref(), b.due.as_deref())
            .then_with(|| by_sort_order(a, b))
            .then_with(|| a.id.cmp(&b.id))
    });
    if !orphans.is_empty() {
        let lane = ctx.lane(None, &orphans, false);
        out.push(Group {
            initiative: None,
            title: "No project".into(),
            lanes: vec![lane],
        });
    }
    let mut banners = ctx.banners;
    banners.blocked_projects = allocation
        .projects
        .iter()
        .filter(|p| p.outcome == Outcome::Blocked)
        .filter_map(|p| {
            p.block_reason.map(|reason| BlockedProject {
                project: p.project.clone(),
                reason,
            })
        })
        .collect();
    Timeline {
        today: plan.today.clone(),
        window_start,
        window_end,
        groups: out,
        banners,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::allocation::{Ready, allocate};
    use crate::assess::assess_all;
    use crate::fixture::plan;

    fn timeline_of(plan: &Plan) -> Timeline {
        let a = assess_all(plan);
        let alloc = allocate(plan, &a, &Ready("ready"));
        timeline(plan, &a, &alloc)
    }

    #[test]
    fn bars_start_where_the_previous_milestone_ends() {
        let plan = plan(&[
            json!({ "id": "i", "kind": "initiative", "title": "Growth" }),
            json!({ "id": "p", "kind": "project", "parent": "i", "status": "working",
                    "startDate": "2026-10-01", "dueDate": "2026-12-31" }),
            json!({ "id": "m1", "kind": "milestone", "parent": "p", "dueDate": "2026-11-01" }),
            json!({ "id": "m2", "kind": "milestone", "parent": "p", "dueDate": "2026-11-20" }),
            json!({ "id": "m3", "kind": "milestone", "parent": "p" }),
            json!({ "id": "t", "parent": "m1", "startDate": "2026-10-20",
                    "dueDate": "2026-10-25" }),
            json!({ "id": "loose", "parent": "p" }),
            json!({ "id": "done", "kind": "project", "status": "landed" }),
        ]);
        let tl = timeline_of(&plan);
        assert_eq!(
            (tl.window_start.as_str(), tl.window_end.as_str()),
            ("2026-10-12", "2027-01-04")
        );
        assert_eq!(tl.groups.len(), 1, "a finished project has no lane");
        assert_eq!(tl.groups[0].title, "Growth");
        let lane = &tl.groups[0].lanes[0];
        let spans: Vec<(&str, Option<&str>)> = lane
            .bars
            .iter()
            .map(|b| (b.start.as_str(), b.end.as_deref()))
            .collect();
        assert_eq!(
            spans,
            [
                ("2026-10-01", Some("2026-11-01")),
                ("2026-11-01", Some("2026-11-20"))
            ]
        );
        assert_eq!(lane.undated[0].milestone, "m3");
        assert_eq!(lane.bars[0].tasks[0].start.as_deref(), Some("2026-10-20"));
        assert_eq!(lane.unplanned, ["loose"]);
        assert_eq!(tl.banners.milestones_without_date, ["m3"]);
        assert_eq!(tl.banners.projects_without_lead, ["p"]);
        assert_eq!(tl.banners.unplanned, 1);
        assert_eq!(tl.banners.blocked_projects[0].reason, BlockReason::NoLead);
    }

    #[test]
    fn milestones_in_no_project_get_their_own_quiet_lane() {
        let plan = plan(&[json!({ "id": "m", "kind": "milestone" })]);
        let tl = timeline_of(&plan);
        let lane = &tl.groups[0].lanes[0];
        assert_eq!((lane.project.as_deref(), lane.active), (None, false));
        assert_eq!(lane.undated[0].start, "2026-10-12");
        assert!(
            tl.banners.milestones_without_date.is_empty(),
            "a lane in no project is never loud"
        );
    }
}
