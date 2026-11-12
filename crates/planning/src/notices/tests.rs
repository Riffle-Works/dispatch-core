//! Ported from the old `warnings.test.ts`: which notice each milestone and
//! project calls for, its lines and recipients, and their order.

use serde_json::{Value, json};

use super::*;
use crate::allocation::{Ready, allocate};
use crate::assess::assess_all;
use crate::fixture::{plan, project_and_milestone};

fn notices_of(plan: &Plan) -> Vec<Notice> {
    let assessments = assess_all(plan);
    let allocation = allocate(plan, &assessments, &Ready("ready"));
    notices(plan, &assessments, &allocation)
}

fn with(days: i64, tasks: &[Value]) -> Plan {
    let mut all = project_and_milestone(days);
    all.extend_from_slice(tasks);
    plan(&all)
}

#[test]
fn an_at_risk_milestone_names_why_and_tells_the_lead_and_watchers() {
    let mut plan = with(
        2,
        &[
            json!({ "id": "a", "parent": "m", "status": "landed" }),
            json!({ "id": "b", "parent": "m", "status": "ready" }),
            json!({ "id": "c", "parent": "m", "status": "ready", "assignee": "human:x" }),
        ],
    );
    plan.settings.watchers = vec!["human:boss".into(), "human:lead".into()];
    let n = &notices_of(&plan)[0];
    assert_eq!(n.kind, NoticeKind::AtRisk);
    assert_eq!(n.reasons, [Risk::UnassignedOpen, Risk::BehindPace]);
    assert_eq!(
        n.lines,
        ["1 open task unassigned", "1/3 done with 2 days left"]
    );
    assert_eq!(n.open, ["b", "c"]);
    assert_eq!(n.unassigned, ["b"]);
    assert_eq!(n.recipients, ["human:lead", "human:boss"]);
}

#[test]
fn overdue_says_how_far_along_and_how_late() {
    let plan = with(
        -3,
        &[json!({ "id": "a", "parent": "m", "status": "ready", "assignee": "human:x" })],
    );
    let n = &notices_of(&plan)[0];
    assert_eq!(n.kind, NoticeKind::Overdue);
    assert_eq!(n.lines[0], "0/1 done, 3 days overdue");
}

#[test]
fn a_rubric_failure_due_soon_wins_over_at_risk_but_not_overdue() {
    let soon = plan(&[
        json!({ "id": "p", "kind": "project", "status": "working", "assignee": "human:lead" }),
        json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-28" }),
        json!({ "id": "t", "parent": "m", "status": "ready" }),
    ]);
    let n = notices_of(&soon);
    assert_eq!(n[0].kind, NoticeKind::InvalidDueSoon);
    assert_eq!(n[0].gaps, [Gap::NoDoneMeans]);
    assert_eq!(n[0].reasons, [Risk::UnassignedOpen, Risk::BehindPace]);

    let late = plan(&[
        json!({ "id": "p", "kind": "project", "status": "working", "assignee": "human:lead" }),
        json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-20" }),
        json!({ "id": "t", "parent": "m", "status": "ready" }),
    ]);
    assert_eq!(notices_of(&late)[0].kind, NoticeKind::Overdue);
}

#[test]
fn a_complete_milestone_is_never_invalid_but_an_empty_one_due_soon_is() {
    let complete = plan(&[
        json!({ "id": "p", "kind": "project", "status": "working", "assignee": "human:lead" }),
        json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-28" }),
        json!({ "id": "t", "parent": "m", "status": "landed" }),
    ]);
    assert!(notices_of(&complete).is_empty(), "nothing to tell");
    let empty = notices_of(&with(3, &[]));
    assert_eq!(empty[0].kind, NoticeKind::InvalidDueSoon);
    assert_eq!(empty[0].gaps, [Gap::NoTasks]);
    // The empty next milestone also blocks the allocation.
    assert_eq!(empty[1].kind, NoticeKind::AllocationBlocked);
    assert_eq!(empty[1].lines, ["next milestone Beta is missing: tasks"]);
}

#[test]
fn a_project_without_a_lead_reaches_the_digest() {
    let plan = plan(&[
        json!({ "id": "p", "kind": "project", "status": "working", "title": "Orion" }),
        json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-12-28",
                "body": "Done means: x" }),
        json!({ "id": "t", "parent": "m" }),
    ]);
    let n = notices_of(&plan);
    assert_eq!(n.len(), 1);
    assert_eq!(n[0].kind, NoticeKind::AllocationBlocked);
    assert_eq!(n[0].block_reason, Some(BlockReason::NoLead));
    assert_eq!(
        n[0].lines,
        [
            "no project lead, so nothing is being assigned",
            "1 open task unassigned"
        ]
    );
    assert!(n[0].recipients.is_empty(), "no lead, no watchers");
}

#[test]
fn inactive_projects_are_not_evaluated() {
    let plan = plan(&[
        json!({ "id": "p", "kind": "project", "status": "draft" }),
        json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-01" }),
        json!({ "id": "t", "parent": "m" }),
    ]);
    assert!(notices_of(&plan).is_empty(), "a draft project is quiet");
}

#[test]
fn notices_come_overdue_then_at_risk_then_invalid_then_blocked() {
    let plan = plan(&[
        json!({ "id": "p", "kind": "project", "status": "working", "assignee": "human:l" }),
        json!({ "id": "risky", "kind": "milestone", "parent": "p", "dueDate": "2026-10-28",
                "body": "Done means: x" }),
        json!({ "id": "r1", "parent": "risky", "status": "ready" }),
        json!({ "id": "late", "kind": "milestone", "parent": "p", "dueDate": "2026-10-20",
                "body": "Done means: x" }),
        json!({ "id": "l1", "parent": "late", "status": "ready" }),
        json!({ "id": "bare", "kind": "milestone", "parent": "p", "dueDate": "2026-10-30" }),
        json!({ "id": "b1", "parent": "bare", "status": "ready" }),
        json!({ "id": "q", "kind": "project", "status": "working" }),
    ]);
    let all = notices_of(&plan);
    let kinds: Vec<(NoticeKind, &str)> = all.iter().map(|n| (n.kind, n.subject.as_str())).collect();
    assert_eq!(
        kinds,
        [
            (NoticeKind::Overdue, "late"),
            (NoticeKind::AtRisk, "risky"),
            (NoticeKind::InvalidDueSoon, "bare"),
            (NoticeKind::AllocationBlocked, "q"),
        ]
    );
}

#[test]
fn days_and_pace_read_as_words() {
    assert_eq!(days_left_words(1), "1 day left");
    assert_eq!(days_left_words(0), "due today");
    assert_eq!(days_left_words(-2), "2 days overdue");
    assert_eq!(pace_line(2, 7, 0), "2/7 done, due today");
}
