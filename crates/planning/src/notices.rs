//! What is worth telling people today: milestones overdue, at risk, or due
//! soon while failing the rubric, and projects whose allocation is blocked.
//! Ported from the old `warnings.ts` (`planWarnings`, the notice lines).
//! Only active projects are evaluated. The old send rule (tell each notice
//! once until its state changes) needs memory between days; these are the
//! notices as of now, and the caller decides what is new.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Serialize;

use crate::allocation::{Allocation, BlockReason, Outcome};
use crate::assess::{Assessment, Risk, Status, compare_milestones, compare_tasks};
use crate::dates;
use crate::index::{Item, Plan};
use crate::rubric::{Gap, missing_line};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    Overdue,
    AtRisk,
    /// Due within the warning window and failing the rubric.
    InvalidDueSoon,
    AllocationBlocked,
}

#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub kind: NoticeKind,
    /// The milestone, or for `allocation_blocked` the project.
    pub subject: String,
    pub title: String,
    pub project: Option<String>,
    pub milestone: Option<String>,
    pub due: Option<String>,
    pub days_left: Option<i64>,
    pub reasons: Vec<Risk>,
    pub gaps: Vec<Gap>,
    pub block_reason: Option<BlockReason>,
    /// Its open tasks in task order, and the unassigned ones among them.
    pub open: Vec<String>,
    pub unassigned: Vec<String>,
    /// The project's lead, then the watchers, without repeats.
    pub recipients: Vec<String>,
    /// Plain lines saying why: "3/7 done with 2 days left".
    pub lines: Vec<String>,
}

fn count_label(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// "2 days left", "due today", "3 days overdue".
pub fn days_left_words(days: i64) -> String {
    let n = usize::try_from(days.unsigned_abs()).unwrap_or(usize::MAX);
    match days {
        0 => "due today".into(),
        d if d > 0 => format!("{} left", count_label(n, "day")),
        _ => format!("{} overdue", count_label(n, "day")),
    }
}

/// "2/7 done with 2 days left", or "2/7 done, 3 days overdue".
pub fn pace_line(completed: usize, scope: usize, days_left: i64) -> String {
    let joiner = if days_left > 0 { " with " } else { ", " };
    format!(
        "{completed}/{scope} done{joiner}{}",
        days_left_words(days_left)
    )
}

fn open_tasks(plan: &Plan, container: Option<&str>) -> (Vec<String>, Vec<String>) {
    let Some(id) = container else {
        return (Vec::new(), Vec::new());
    };
    let mut open: Vec<&Item> = plan
        .tasks_in(id)
        .into_iter()
        .filter(|t| t.is_open())
        .collect();
    open.sort_by(|a, b| compare_tasks(a, b));
    let unassigned = open
        .iter()
        .filter(|t| t.assignee.is_none())
        .map(|t| t.id.clone())
        .collect();
    (open.iter().map(|t| t.id.clone()).collect(), unassigned)
}

fn recipients(plan: &Plan, project: Option<&str>) -> Vec<String> {
    let lead = project
        .and_then(|p| plan.get(p))
        .and_then(|p| p.assignee.clone());
    let mut out: Vec<String> = Vec::new();
    for who in lead
        .into_iter()
        .chain(plan.settings.watchers.iter().cloned())
    {
        if !out.contains(&who) {
            out.push(who);
        }
    }
    out
}

fn milestone_lines(
    plan: &Plan,
    a: &Assessment,
    kind: NoticeKind,
    unassigned: usize,
) -> Vec<String> {
    let mut lines = Vec::new();
    let pace = a
        .days_left
        .map(|d| pace_line(a.progress.completed, a.progress.scope, d));
    if kind == NoticeKind::Overdue && !a.reasons.contains(&Risk::BehindPace) {
        lines.extend(pace.clone());
    }
    for reason in &a.reasons {
        match reason {
            Risk::UnassignedOpen => {
                lines.push(format!(
                    "{} unassigned",
                    count_label(unassigned, "open task")
                ));
            }
            Risk::Stalled => {
                if let Some(ms) = a.last_change.as_deref().and_then(dates::instant_ms) {
                    let days = usize::try_from(plan.now_ms.saturating_sub(ms) / dates::DAY_MS)
                        .unwrap_or(0);
                    lines.push(format!("no change in {}", count_label(days, "day")));
                }
            }
            Risk::BehindPace => lines.extend(pace.clone()),
        }
    }
    let gaps = a.rubric.as_ref().map_or(&[][..], |r| &r.gaps[..]);
    if !gaps.is_empty() {
        lines.push(missing_line(gaps));
    }
    lines
}

/// Which notice a milestone calls for, if any: overdue wins, then a rubric
/// failure due soon (never on a complete milestone), then at risk.
fn classify(a: &Assessment, warn_lead_days: i64) -> Option<NoticeKind> {
    let invalid = a.rubric.as_ref().is_some_and(|r| !r.valid);
    match a.status {
        Status::Overdue => Some(NoticeKind::Overdue),
        s if s != Status::Complete
            && invalid
            && a.days_left
                .is_some_and(|d| (0..=warn_lead_days).contains(&d)) =>
        {
            Some(NoticeKind::InvalidDueSoon)
        }
        Status::AtRisk => Some(NoticeKind::AtRisk),
        _ => None,
    }
}

/// Today's notices: by kind, then milestone display order, then project
/// order.
pub fn notices(
    plan: &Plan,
    assessments: &BTreeMap<String, Assessment>,
    allocation: &Allocation,
) -> Vec<Notice> {
    let warn = plan.settings.tuning.warn_lead_days;
    let mut milestones: Vec<&Item> = plan
        .of_kind("milestone")
        .filter(|m| {
            m.project
                .as_deref()
                .is_some_and(|p| plan.is_active_project(p))
        })
        .collect();
    milestones.sort_by(|a, b| compare_milestones(plan, assessments)(a, b));
    let mut out: Vec<Notice> = Vec::new();
    for m in milestones {
        let Some(a) = assessments.get(&m.id) else {
            continue;
        };
        let Some(kind) = classify(a, warn) else {
            continue;
        };
        let (open, unassigned) = open_tasks(plan, Some(&m.id));
        out.push(Notice {
            kind,
            subject: m.id.clone(),
            title: m.title.clone(),
            project: m.project.clone(),
            milestone: Some(m.id.clone()),
            due: m.due.clone(),
            days_left: a.days_left,
            reasons: a.reasons.clone(),
            gaps: a
                .rubric
                .as_ref()
                .map(|r| r.gaps.clone())
                .unwrap_or_default(),
            block_reason: None,
            lines: milestone_lines(plan, a, kind, unassigned.len()),
            open,
            unassigned,
            recipients: recipients(plan, m.project.as_deref()),
        });
    }
    for p in &allocation.projects {
        let Some(reason) = p.block_reason.filter(|_| p.outcome == Outcome::Blocked) else {
            continue;
        };
        let next = p.next_milestone.as_deref();
        let (open, unassigned) = open_tasks(plan, next);
        let mut lines = vec![match reason {
            BlockReason::NoLead => reason.words().to_owned(),
            BlockReason::NextMilestoneInvalid => format!(
                "next milestone {} is {}",
                next.and_then(|m| plan.get(m))
                    .map_or("", |m| m.title.as_str()),
                missing_line(&p.gaps)
            ),
        }];
        if !unassigned.is_empty() {
            lines.push(format!(
                "{} unassigned",
                count_label(unassigned.len(), "open task")
            ));
        }
        out.push(Notice {
            kind: NoticeKind::AllocationBlocked,
            subject: p.project.clone(),
            title: p.title.clone(),
            project: Some(p.project.clone()),
            milestone: p.next_milestone.clone(),
            due: next.and_then(|m| plan.get(m)).and_then(|m| m.due.clone()),
            days_left: next
                .and_then(|m| assessments.get(m))
                .and_then(|a| a.days_left),
            reasons: Vec::new(),
            gaps: p.gaps.clone(),
            block_reason: Some(reason),
            open,
            unassigned,
            recipients: recipients(plan, Some(&p.project)),
            lines,
        });
    }
    // Stable: milestone notices already sit in display order, and blocked
    // projects in timeline order.
    out.sort_by_key(|n| n.kind);
    out
}

#[cfg(test)]
mod tests;
