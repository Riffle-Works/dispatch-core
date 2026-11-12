//! Step 16: today's planner fixtures (`plan-manager.test.ts`) validate, or
//! are refused, as they are today.

use runner::plan::{body, validate, waves};
use serde_json::{Value, json};

fn sample() -> Value {
    json!({
        "milestone": { "title": "Ship the widget", "description": "Build the whole widget." },
        "tasks": [
            { "title": "Design the widget", "description": "Sketch the API.",
              "acceptanceCriteria": ["API sketch reviewed"], "blockedByIndices": [], "priority": "high" },
            { "title": "Implement the widget", "description": "Write the code.",
              "acceptanceCriteria": ["Tests pass"], "blockedByIndices": [0], "priority": "medium" },
        ],
    })
}

fn one(task: &Value) -> Value {
    json!({ "tasks": [task] })
}

fn task(fields: &Value) -> Value {
    let mut t = json!({ "title": "T", "description": "", "acceptanceCriteria": [],
                        "blockedByIndices": [], "priority": "none" });
    for (k, v) in fields.as_object().unwrap() {
        t[k] = v.clone();
    }
    t
}

#[test]
fn todays_sample_proposal_validates_with_its_dependencies() {
    let plan = validate(&sample()).unwrap();
    assert_eq!(plan.milestone.unwrap().title, "Ship the widget");
    assert_eq!(plan.tasks[1].blocked_by_indices, [0]);
    assert!(body(&plan.tasks[1]).contains("- Tests pass"));
}

#[test]
fn declared_writes_and_risk_are_carried() {
    let plan = validate(&one(&task(
        &json!({ "writes": ["migrations/001.sql"], "risk": "elevated" }),
    )))
    .unwrap();
    assert_eq!(
        plan.tasks[0].writes.as_deref(),
        Some(&["migrations/001.sql".to_owned()][..])
    );
    assert_eq!(plan.tasks[0].risk.as_deref(), Some("elevated"));
}

#[test]
fn bad_proposals_are_refused_as_today() {
    let cases = [
        (json!({ "tasks": "nope" }), "tasks must be an array"),
        (
            one(&task(&json!({ "title": "   " }))),
            "title must be a non-empty string",
        ),
        (
            one(&task(&json!({ "priority": "super-urgent" }))),
            "invalid priority: super-urgent (expected urgent|high|medium|low|none)",
        ),
        (
            one(&task(&json!({ "blockedByIndices": [5] }))),
            "out-of-range index 5",
        ),
        (
            one(&task(&json!({ "blockedByIndices": [0] }))),
            "cannot list itself",
        ),
        (
            json!({ "tasks": [task(&json!({ "blockedByIndices": [1] })), task(&json!({ "blockedByIndices": [0] }))] }),
            "blockedByIndices contains a cycle",
        ),
        (one(&task(&json!({ "risk": "huge" }))), "invalid risk: huge"),
        (
            one(&task(&json!({ "acceptanceCriteria": "x" }))),
            "acceptanceCriteria must be a list",
        ),
        (
            json!({ "milestone": { "title": "" }, "tasks": [] }),
            "milestone.title",
        ),
    ];
    for (proposal, says) in cases {
        let err = validate(&proposal).unwrap_err();
        assert!(err.contains(says), "{proposal}: {err}");
    }
}

#[test]
fn duplicate_dependencies_collapse_into_one() {
    let plan = validate(
        &json!({ "tasks": [task(&json!({})), task(&json!({ "blockedByIndices": [0, 0] }))] }),
    )
    .unwrap();
    assert_eq!(plan.tasks[1].blocked_by_indices, [0]);
}

#[test]
fn waves_follow_the_longest_chain_of_dependencies() {
    assert_eq!(waves(&[vec![], vec![0], vec![0, 1], vec![]]), [0, 1, 2, 0]);
}
