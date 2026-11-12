//! Each warning the audit raises, and the ones it keeps quiet.

use serde_json::{Value, json};

use super::*;
use crate::allocation::{Ready, allocate};
use crate::assess::assess_all;
use crate::fixture::{plan_with, project_and_milestone};
use crate::graph::graph;
use crate::settings::{Scale, Settings};

fn audit_of(tasks: &[Value], settings: Settings) -> Audit {
    let plan = plan_with(tasks, settings);
    let assessments = assess_all(&plan);
    let allocation = allocate(&plan, &assessments, &Ready("ready"));
    let graph = graph(&plan, None);
    audit(
        &plan,
        Inputs {
            assessments: &assessments,
            allocation: &allocation,
            graph: &graph,
        },
    )
}

fn of(audit: &Audit, kind: Kind) -> Vec<&Warning> {
    audit.warnings.iter().filter(|w| w.kind == kind).collect()
}

#[test]
fn missing_estimates_are_grouped_by_container_unless_estimates_are_off() {
    let mut t = project_and_milestone(30);
    t.extend([
        json!({ "id": "a", "parent": "m" }),
        json!({ "id": "b", "parent": "m", "estimate": 2 }),
        json!({ "id": "c", "parent": "m", "status": "landed" }),
        json!({ "id": "loose" }),
    ]);
    let a = audit_of(&t, Settings::default());
    let w = of(&a, Kind::MissingEstimate);
    let found: Vec<(&str, Vec<String>)> = w
        .iter()
        .map(|w| (w.subject.as_str(), w.tasks.clone()))
        .collect();
    assert_eq!(
        found,
        [
            ("m", vec!["a".to_owned()]),
            ("none", vec!["loose".to_owned()])
        ]
    );
    assert_eq!(w[0].project.as_deref(), Some("p"));
    assert_eq!(w[0].severity, Severity::Gap);

    let off = Settings {
        estimates: Scale::NotUsed,
        ..Settings::default()
    };
    assert!(
        of(&audit_of(&t, off), Kind::MissingEstimate).is_empty(),
        "estimates are off"
    );
}

#[test]
fn over_allocation_and_missing_capacity_are_per_person() {
    let mut settings = Settings::default();
    settings.capacity.insert("human:a".into(), 3.0);
    let t = [
        json!({ "id": "x", "assignee": "human:a", "status": "working", "estimate": 2 }),
        json!({ "id": "y", "assignee": "human:a", "status": "ready", "estimate": 2 }),
        json!({ "id": "z", "assignee": "human:b", "status": "ready", "estimate": 1 }),
        json!({ "id": "later", "assignee": "human:a", "estimate": 9 }),
    ];
    let a = audit_of(&t, settings);
    let over = of(&a, Kind::OverAllocated);
    assert_eq!(over.len(), 1);
    assert_eq!(over[0].subject, "human:a");
    assert_eq!(
        over[0].detail,
        "holds 4 points of committed work against a capacity of 3"
    );
    assert_eq!(over[0].tasks, ["x", "y"], "backlog work is not counted");
    assert_eq!(of(&a, Kind::NoCapacity)[0].subject, "human:b");
}

#[test]
fn chains_two_deep_and_cycles_are_risks() {
    let t = [
        json!({ "id": "root" }),
        json!({ "id": "mid", "blockedBy": ["root"] }),
        json!({ "id": "end", "blockedBy": ["mid"] }),
        json!({ "id": "short", "blockedBy": ["lone"] }),
        json!({ "id": "lone" }),
        json!({ "id": "c1", "blockedBy": ["c2"] }),
        json!({ "id": "c2", "blockedBy": ["c1"] }),
        json!({ "id": "fixed", "status": "landed" }),
        json!({ "id": "free", "blockedBy": ["fixed"] }),
    ];
    let a = audit_of(&t, Settings::default());
    let chains = of(&a, Kind::BlockedChain);
    assert_eq!(chains.len(), 1, "a single hop is not a chain");
    assert_eq!(chains[0].subject, "root");
    assert_eq!(chains[0].tasks, ["end", "mid"]);
    assert_eq!(chains[0].detail, "holds up 2 open tasks, 2 deep");
    let cycles = of(&a, Kind::Cycle);
    assert_eq!(cycles[0].tasks, ["c1", "c2"]);
    assert_eq!(a.warnings[0].severity, Severity::Risk, "risks come first");
}

#[test]
fn slipping_dates_and_dates_past_their_container() {
    let mut t = project_and_milestone(-2);
    t.extend([
        json!({ "id": "a", "parent": "m", "assignee": "human:x", "estimate": 1,
                "status": "ready", "dueDate": "2026-12-01" }),
    ]);
    let a = audit_of(&t, Settings::default());
    let slip = of(&a, Kind::Slipping);
    assert_eq!(slip[0].subject, "m");
    assert_eq!(
        slip[0].detail,
        "milestone overdue: 0/1 done, 2 days overdue"
    );
    let after = of(&a, Kind::DueAfterContainer);
    assert_eq!(after[0].subject, "a");
    assert!(
        after[0].detail.contains("after its milestone Beta"),
        "{}",
        after[0].detail
    );
}

#[test]
fn active_projects_without_a_lead_or_with_loose_work_are_gaps() {
    let t = [
        json!({ "id": "p", "kind": "project", "status": "working", "title": "Orion" }),
        json!({ "id": "loose", "parent": "p", "estimate": 1 }),
        json!({ "id": "q", "kind": "project", "status": "working", "assignee": "human:l" }),
        json!({ "id": "m", "kind": "milestone", "parent": "q", "dueDate": "2026-12-01" }),
        json!({ "id": "t", "parent": "m", "estimate": 1 }),
        json!({ "id": "idle", "kind": "project", "status": "draft" }),
        json!({ "id": "idle-task", "parent": "idle", "estimate": 1 }),
    ];
    let a = audit_of(&t, Settings::default());
    assert_eq!(of(&a, Kind::NoLead)[0].subject, "p");
    let invalid = of(&a, Kind::InvalidMilestone);
    assert_eq!(invalid[0].subject, "m");
    assert_eq!(invalid[0].project.as_deref(), Some("q"));
    let unplanned = of(&a, Kind::Unplanned);
    assert_eq!(unplanned.len(), 1, "an inactive project is not audited");
    assert_eq!(unplanned[0].tasks, ["loose"]);
    assert_eq!(a.counts["no_lead"], 1);
}
