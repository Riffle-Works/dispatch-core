//! Each container's status (on track, at risk, overdue, …), its risk
//! reasons, and each project's next milestone. Ported from the old
//! `assess.ts`; the time of a task's last change is its `updated` stamp,
//! so "stalled" means none of a container's tasks was touched lately.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;

use crate::dates::{self, DAY_MS};
use crate::index::{Item, Plan, by_created, by_sort_order, priority_rank, undated_last};
use crate::progress::{Progress, progress_of};
use crate::rubric::{Rubric, rubric};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// No tasks yet.
    Empty,
    /// Nothing left open.
    Complete,
    /// Open work and no target date.
    Unscheduled,
    Overdue,
    /// Due within the warning window with a risk reason.
    AtRisk,
    OnTrack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Open tasks with nobody on them.
    UnassignedOpen,
    /// No task touched for `stallDays`.
    Stalled,
    /// More work left than time left in the pace window.
    BehindPace,
}

/// A container's standing.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Assessment {
    pub id: String,
    pub status: Status,
    /// Days until its due date; negative once past; `None` without one.
    pub days_left: Option<i64>,
    /// Why it is at risk or overdue; empty otherwise.
    pub reasons: Vec<Risk>,
    pub progress: Progress,
    /// A milestone's rubric; `None` for other containers.
    pub rubric: Option<Rubric>,
    /// Whether it is its project's next milestone.
    pub is_next: bool,
    /// The latest `updated` among its tasks.
    pub last_change: Option<String>,
}

/// The risk reasons of open work with a date, in a fixed order.
/// Behind pace compares `open/scope > clamp(daysLeft, 0, window)/window`
/// without dividing.
pub fn risk_reasons(
    progress: &Progress,
    days_left: i64,
    last_change_ms: Option<i64>,
    plan: &Plan,
) -> Vec<Risk> {
    let tuning = &plan.settings.tuning;
    let mut reasons = Vec::new();
    if progress.open_unassigned > 0 {
        reasons.push(Risk::UnassignedOpen);
    }
    if last_change_ms
        .is_some_and(|ms| plan.now_ms.saturating_sub(ms) > tuning.stall_days.saturating_mul(DAY_MS))
    {
        reasons.push(Risk::Stalled);
    }
    let window = tuning.pace_window_days;
    if window > 0 && progress.scope > 0 {
        let remaining = days_left.clamp(0, window);
        let open = i64::try_from(progress.open).unwrap_or(i64::MAX);
        let scope = i64::try_from(progress.scope).unwrap_or(i64::MAX);
        if open.saturating_mul(window) > remaining.saturating_mul(scope) {
            reasons.push(Risk::BehindPace);
        }
    }
    reasons
}

/// Status by precedence: empty, complete, unscheduled, overdue, at risk
/// (due within `warn_lead_days` with a reason), on track.
pub fn status_of(
    progress: &Progress,
    days_left: Option<i64>,
    reasons: &[Risk],
    warn_lead_days: i64,
) -> Status {
    match days_left {
        _ if progress.total == 0 => Status::Empty,
        _ if progress.open == 0 => Status::Complete,
        None => Status::Unscheduled,
        Some(d) if d < 0 => Status::Overdue,
        Some(d) if d <= warn_lead_days && !reasons.is_empty() => Status::AtRisk,
        Some(_) => Status::OnTrack,
    }
}

/// One container's assessment.
fn assess(plan: &Plan, item: &Item) -> Assessment {
    let tasks = plan.tasks_in(&item.id);
    let progress = progress_of(&tasks);
    let last = tasks
        .iter()
        .filter_map(|t| dates::instant_ms(&t.updated).map(|ms| (ms, &t.updated)))
        .max_by_key(|(ms, _)| *ms);
    let days_left = item
        .due
        .as_deref()
        .and_then(|d| dates::diff(d, &plan.today));
    let candidates = match days_left {
        Some(d) if progress.open > 0 => risk_reasons(&progress, d, last.map(|(ms, _)| ms), plan),
        _ => Vec::new(),
    };
    let status = status_of(
        &progress,
        days_left,
        &candidates,
        plan.settings.tuning.warn_lead_days,
    );
    Assessment {
        id: item.id.clone(),
        status,
        days_left,
        reasons: if matches!(status, Status::AtRisk | Status::Overdue) {
            candidates
        } else {
            Vec::new()
        },
        progress,
        rubric: (item.kind == "milestone").then(|| rubric(plan, item)),
        is_next: false,
        last_change: last.map(|(_, at)| at.clone()),
    }
}

/// Every container assessed, with each project's next milestone marked.
pub fn assess_all(plan: &Plan) -> BTreeMap<String, Assessment> {
    let mut all: BTreeMap<String, Assessment> = plan
        .items
        .values()
        .filter(|i| !i.is_task())
        .map(|i| (i.id.clone(), assess(plan, i)))
        .collect();
    for project in plan.of_kind("project") {
        if let Some(next) = next_milestone(plan, &project.id, &all)
            && let Some(a) = all.get_mut(&next)
        {
            a.is_next = true;
        }
    }
    all
}

/// A project's next milestone: the first in date order (undated last) that
/// is not complete. Empty and overdue ones stay next, so a missing input
/// blocks the project instead of being skipped.
pub fn next_milestone(
    plan: &Plan,
    project: &str,
    assessments: &BTreeMap<String, Assessment>,
) -> Option<String> {
    plan.milestones_of(project)
        .into_iter()
        .find(|m| {
            assessments
                .get(&m.id)
                .is_none_or(|a| a.status != Status::Complete)
        })
        .map(|m| m.id.clone())
}

/// Milestone display order: overdue first, then higher weight, target date
/// (undated last), project priority, sort order and id.
pub fn compare_milestones<'p>(
    plan: &'p Plan,
    assessments: &'p BTreeMap<String, Assessment>,
) -> impl Fn(&Item, &Item) -> Ordering + 'p {
    move |a, b| {
        let overdue = |m: &Item| {
            assessments
                .get(&m.id)
                .is_none_or(|x| x.status != Status::Overdue)
        };
        let weight = |m: &Item| plan.settings.weights.get(&m.id).copied().unwrap_or(0.0);
        let project = |m: &Item| {
            m.project
                .as_deref()
                .and_then(|p| plan.get(p))
                .map_or(5, |p| priority_rank(&p.priority))
        };
        overdue(a)
            .cmp(&overdue(b))
            .then_with(|| weight(b).total_cmp(&weight(a)))
            .then_with(|| undated_last(a.due.as_deref(), b.due.as_deref()))
            .then_with(|| project(a).cmp(&project(b)))
            .then_with(|| by_sort_order(a, b))
            .then_with(|| a.id.cmp(&b.id))
    }
}

/// Task order: priority (none last), oldest first, then id.
pub fn compare_tasks(a: &Item, b: &Item) -> Ordering {
    priority_rank(&a.priority)
        .cmp(&priority_rank(&b.priority))
        .then_with(|| by_created(a, b))
        .then_with(|| a.id.cmp(&b.id))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixture::{plan, project_and_milestone};

    fn with_tasks(days: i64, tasks: &[serde_json::Value]) -> Plan {
        let mut all = project_and_milestone(days);
        all.extend_from_slice(tasks);
        plan(&all)
    }

    /// A time ending in a zero is written without it, and as text `.12Z`
    /// sorts after `.123Z`.
    #[test]
    fn tasks_made_milliseconds_apart_stay_oldest_first() {
        let made = |id: &str, at: &str| json!({ "id": id, "created": at });
        let plan = with_tasks(
            5,
            &[
                made("b", "2026-10-01T09:00:00.12Z"),
                made("c", "2026-10-01T09:00:00.123Z"),
                made("a", "2026-10-01T09:00:00Z"),
            ],
        );
        let mut tasks: Vec<&Item> = ["c", "b", "a"]
            .iter()
            .filter_map(|id| plan.get(id))
            .collect();
        tasks.sort_by(|a, b| compare_tasks(a, b));
        let order: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(order, ["a", "b", "c"]);
    }

    /// The design doc's example: 3/7 done with 2 days left is behind pace.
    #[test]
    fn three_of_seven_done_with_two_days_left_is_at_risk() {
        let mut tasks = Vec::new();
        for i in 0..7 {
            let status = if i < 3 { "landed" } else { "ready" };
            tasks.push(
                json!({ "id": format!("t{i}"), "parent": "m", "status": status,
                               "assignee": "human:lead" }),
            );
        }
        let plan = with_tasks(2, &tasks);
        let a = &assess_all(&plan)["m"];
        assert_eq!(a.status, Status::AtRisk);
        assert_eq!(a.reasons, [Risk::BehindPace]);
        assert_eq!(a.days_left, Some(2));
    }

    /// Ported from the old precedence table.
    #[test]
    fn status_precedence() {
        let p = |total, open| Progress {
            total,
            open,
            scope: total,
            ..Progress::default()
        };
        let r = [Risk::Stalled];
        assert_eq!(status_of(&p(0, 0), Some(-3), &r, 7), Status::Empty);
        assert_eq!(status_of(&p(2, 0), Some(-3), &r, 7), Status::Complete);
        assert_eq!(status_of(&p(2, 1), None, &r, 7), Status::Unscheduled);
        assert_eq!(status_of(&p(2, 1), Some(-1), &[], 7), Status::Overdue);
        assert_eq!(status_of(&p(2, 1), Some(7), &r, 7), Status::AtRisk);
        assert_eq!(status_of(&p(2, 1), Some(8), &r, 7), Status::OnTrack);
        assert_eq!(status_of(&p(2, 1), Some(3), &[], 7), Status::OnTrack);
    }

    #[test]
    fn unassigned_and_stalled_are_reasons_and_a_zero_window_turns_pace_off() {
        let mut plan = with_tasks(
            3,
            &[json!({ "id": "t", "parent": "m", "status": "ready",
                      "updated": "2026-10-10T09:00:00.000Z" })],
        );
        plan.settings.tuning.pace_window_days = 0;
        let a = &assess_all(&plan)["m"];
        assert_eq!(a.reasons, [Risk::UnassignedOpen, Risk::Stalled]);
        assert_eq!(a.last_change.as_deref(), Some("2026-10-10T09:00:00.000Z"));
    }

    #[test]
    fn a_recently_closed_task_counts_as_movement() {
        let plan = with_tasks(
            3,
            &[
                json!({ "id": "a", "parent": "m", "status": "ready", "assignee": "human:x",
                        "updated": "2026-10-01T09:00:00.000Z" }),
                json!({ "id": "b", "parent": "m", "status": "landed" }),
            ],
        );
        let a = &assess_all(&plan)["m"];
        assert!(!a.reasons.contains(&Risk::Stalled), "{a:?}");
    }

    /// The next milestone is the first not complete in date order; an empty
    /// or overdue one stays next so it blocks instead of being skipped.
    #[test]
    fn the_next_milestone_never_skips_ahead() {
        let plan = plan(&[
            json!({ "id": "p", "kind": "project", "status": "working" }),
            json!({ "id": "m1", "kind": "milestone", "parent": "p", "dueDate": "2026-10-01" }),
            json!({ "id": "done", "parent": "m1", "status": "landed" }),
            json!({ "id": "m2", "kind": "milestone", "parent": "p", "dueDate": "2026-10-20" }),
            json!({ "id": "m3", "kind": "milestone", "parent": "p" }),
            json!({ "id": "late", "parent": "m3" }),
        ]);
        let all = assess_all(&plan);
        assert_eq!(next_milestone(&plan, "p", &all).as_deref(), Some("m2"));
        assert!(all["m2"].is_next && !all["m3"].is_next);
        assert_eq!(all["m2"].status, Status::Empty);
    }

    #[test]
    fn overdue_milestones_come_first_then_weight_then_date() {
        let mut plan = plan(&[
            json!({ "id": "a", "kind": "milestone", "dueDate": "2026-11-20" }),
            json!({ "id": "b", "kind": "milestone", "dueDate": "2026-11-10" }),
            json!({ "id": "c", "kind": "milestone", "dueDate": "2026-10-01" }),
            json!({ "id": "c1", "parent": "c" }),
            json!({ "id": "d", "kind": "milestone" }),
        ]);
        plan.settings.weights.insert("a".into(), 2.0);
        let all = assess_all(&plan);
        let mut ms: Vec<&Item> = plan.of_kind("milestone").collect();
        ms.sort_by(|x, y| compare_milestones(&plan, &all)(x, y));
        let ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["c", "a", "b", "d"]);
    }
}
