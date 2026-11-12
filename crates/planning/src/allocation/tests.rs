//! Ported from the old `allocation.test.ts`, plus capacity.

use home::model::StatusModel;
use serde_json::{Value, json};

use super::*;
use crate::assess::assess_all;
use crate::fixture::{NOW_MS, TODAY, board, project_and_milestone};
use crate::settings::Settings;

fn model() -> StatusModel {
    StatusModel::from_config(&json!({ "statuses": [
        { "name": "Triage", "type": "triage" }, "draft", "ready", "working", "landed", "dropped"
    ]}))
    .unwrap()
}

fn plan_of(tasks: &[Value], settings: Settings) -> Plan {
    Plan::new(&board(tasks), &model(), settings, TODAY.into(), NOW_MS)
}

fn run(plan: &Plan) -> Allocation {
    allocate(plan, &assess_all(plan), &Ready("ready"))
}

/// Project `p` (lead `human:lead`), next milestone `m` due in 5 days, and a
/// later milestone `m2`.
fn happy() -> Vec<Value> {
    let mut t = project_and_milestone(5);
    t.extend([
        json!({ "id": "low", "parent": "m", "priority": "low", "status": "ready" }),
        json!({ "id": "high", "parent": "m", "priority": "high", "status": "draft",
                "estimate": 3 }),
        json!({ "id": "mine", "parent": "m", "assignee": "human:x", "status": "working" }),
        json!({ "id": "tri", "parent": "m", "status": "Triage" }),
        json!({ "id": "shut", "parent": "m", "status": "landed" }),
        json!({ "id": "m2", "kind": "milestone", "parent": "p", "dueDate": "2026-12-01",
                "body": "Done means: later" }),
        json!({ "id": "later", "parent": "m2" }),
    ]);
    t
}

#[test]
fn the_next_milestone_only_in_task_order_backlog_moves_to_ready() {
    let a = run(&plan_of(&happy(), Settings::default()));
    let p = &a.projects[0];
    assert_eq!(p.outcome, Outcome::Allocate);
    assert_eq!(p.next_milestone.as_deref(), Some("m"));
    let given: Vec<(&str, Option<&str>)> = p
        .actions
        .iter()
        .map(|x| (x.task.as_str(), x.to_status.as_deref()))
        .collect();
    assert_eq!(given, [("high", Some("ready")), ("low", None)]);
    assert!(p.actions.iter().all(|x| x.assignee == "human:lead"));
    let skipped: Vec<(&str, SkipReason)> = p
        .skipped
        .iter()
        .map(|s| (s.task.as_str(), s.reason))
        .collect();
    assert_eq!(
        skipped,
        [
            ("mine", SkipReason::AlreadyAssigned),
            ("tri", SkipReason::Triage)
        ]
    );
    assert_eq!(
        a.totals,
        Totals {
            actions: 2,
            blocked_projects: 0,
            skipped: 2
        }
    );
    assert_eq!(a.today, TODAY);
}

#[test]
fn a_project_with_no_lead_is_blocked() {
    let mut t = happy();
    t[0] = json!({ "id": "p", "kind": "project", "status": "working" });
    let p = &run(&plan_of(&t, Settings::default())).projects[0];
    assert_eq!(p.outcome, Outcome::Blocked);
    assert_eq!(p.block_reason, Some(BlockReason::NoLead));
    assert!(p.actions.is_empty(), "nothing is assigned");
}

#[test]
fn an_invalid_next_milestone_blocks_and_never_skips_ahead() {
    let mut t = happy();
    t[1] = json!({ "id": "m", "kind": "milestone", "parent": "p", "dueDate": "2026-10-30" });
    let a = run(&plan_of(&t, Settings::default()));
    let p = &a.projects[0];
    assert_eq!(p.outcome, Outcome::Blocked);
    assert_eq!(p.block_reason, Some(BlockReason::NextMilestoneInvalid));
    assert_eq!(p.gaps, [Gap::NoDoneMeans]);
    assert!(p.actions.is_empty(), "m2's task is not taken instead");
    assert_eq!(a.totals.blocked_projects, 1);
}

#[test]
fn an_empty_next_milestone_blocks_its_project() {
    let p = &run(&plan_of(&project_and_milestone(5), Settings::default())).projects[0];
    assert_eq!(p.outcome, Outcome::Blocked);
    assert_eq!(p.gaps, [Gap::NoTasks]);
}

#[test]
fn an_overdue_but_valid_milestone_still_allocates() {
    let mut t = project_and_milestone(-3);
    t.push(json!({ "id": "t", "parent": "m", "status": "ready" }));
    let p = &run(&plan_of(&t, Settings::default())).projects[0];
    assert_eq!(p.outcome, Outcome::Allocate);
}

#[test]
fn everything_assigned_is_nothing_to_do_and_inactive_is_quiet() {
    let mut t = project_and_milestone(5);
    t.push(json!({ "id": "t", "parent": "m", "assignee": "human:x", "status": "ready" }));
    let p = &run(&plan_of(&t, Settings::default())).projects[0];
    assert_eq!(p.outcome, Outcome::NothingToDo);

    // A draft project is not active: left alone even with no lead.
    let quiet = run(&plan_of(
        &[json!({ "id": "p", "kind": "project", "status": "draft" })],
        Settings::default(),
    ));
    assert_eq!(quiet.projects[0].outcome, Outcome::Inactive);
    assert_eq!(quiet.totals.blocked_projects, 0);
}

#[test]
fn a_project_without_milestones_has_no_open_milestone() {
    let t = [json!({ "id": "p", "kind": "project", "status": "working",
                     "assignee": "human:lead" })];
    let p = &run(&plan_of(&t, Settings::default())).projects[0];
    assert_eq!(p.outcome, Outcome::NoOpenMilestone);
}

/// Planning again after applying every action yields no actions.
#[test]
fn planning_again_after_applying_yields_nothing() {
    let plan = plan_of(&happy(), Settings::default());
    let first = run(&plan);
    let mut tasks = happy();
    for action in &first.projects[0].actions {
        let t = tasks
            .iter_mut()
            .find(|t| t["id"] == action.task.as_str())
            .unwrap();
        t["assignee"] = json!(action.assignee);
        if let Some(s) = &action.to_status {
            t["status"] = json!(s);
        }
    }
    let again = run(&plan_of(&tasks, Settings::default()));
    assert_eq!(again.totals.actions, 0);
    assert_eq!(again.projects[0].outcome, Outcome::NothingToDo);
}

/// Capacity never stops an action; one that takes the lead past it says so,
/// and each person's load counts only committed work.
#[test]
fn capacity_is_reported_never_enforced() {
    let mut settings = Settings::default();
    settings.capacity.insert("human:lead".into(), 4.0);
    settings.default_capacity = Some(10.0);
    let mut t = happy();
    t.push(
        json!({ "id": "held", "assignee": "human:lead", "status": "working",
                   "estimate": 2 }),
    );
    t.push(
        json!({ "id": "idea", "assignee": "human:lead", "status": "draft",
                   "estimate": 8 }),
    );
    let a = run(&plan_of(&t, settings));
    let flags: Vec<(&str, bool)> = a.projects[0]
        .actions
        .iter()
        .map(|x| (x.task.as_str(), x.over_capacity))
        .collect();
    assert_eq!(flags, [("high", true), ("low", true)]);
    let lead = a.people.iter().find(|l| l.person == "human:lead").unwrap();
    assert_eq!(lead.tasks, ["held"], "backlog work is not committed");
    assert!((lead.points - 2.0).abs() < f64::EPSILON);
    assert!((lead.planned - 5.0).abs() < f64::EPSILON);
    assert!(lead.over);
    let x = a.people.iter().find(|l| l.person == "human:x").unwrap();
    assert_eq!((x.capacity, x.unestimated, x.over), (Some(10.0), 1, false));
}

#[test]
fn the_comment_names_the_project_milestone_and_date() {
    assert_eq!(
        comment("Orion", "Beta", Some("2026-10-28")),
        "Assigned by the allocation: you lead Orion and this is in its next milestone Beta, \
         due Oct 28, 2026."
    );
    assert!(comment("Orion", "Beta", None).ends_with("milestone Beta."));
}
