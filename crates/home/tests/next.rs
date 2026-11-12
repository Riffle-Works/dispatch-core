//! `task.next` against a fixture board: the same answers the old core's
//! `dispatchableTasks` and `rankTasks` give.

use home::model::{Fields, StatusModel};
use home::next::{Weights, by_id, dispatchable, rank};
use home::{Command, HomeRules};
use sequence::Sequencer;
use serde_json::{Value, json};

const DAY: i64 = 86_400_000;
const NOW: i64 = 1_794_416_400_000;

fn board(tasks: &[(&str, Value)]) -> Sequencer<HomeRules> {
    let mut log = Sequencer::<HomeRules>::in_memory().unwrap();
    for (n, (id, fields)) in tasks.iter().enumerate() {
        let mut fields: Fields = serde_json::from_value(fields.clone()).unwrap();
        // `created` is stamped by the rules; age the fixture by its `ageDays`.
        let age = fields
            .remove("ageDays")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        fields.entry("kind".into()).or_insert(json!("task"));
        fields.entry("status".into()).or_insert(json!("ready"));
        fields.entry("priority".into()).or_insert(json!("none"));
        let command = Command::Create {
            id: (*id).into(),
            fields,
        };
        log.submit(&format!("c{n}"), "human:w", NOW - age * DAY, &command)
            .unwrap();
    }
    log
}

fn ids(list: &[(&str, &home::Task)]) -> Vec<String> {
    list.iter().map(|(id, _)| (*id).to_owned()).collect()
}

#[test]
fn candidates_are_unstarted_unblocked_plain_tasks_in_priority_then_age_order() {
    let log = board(&[
        ("t-low", json!({ "priority": "low", "ageDays": 9 })),
        ("t-urgent", json!({ "priority": "urgent", "ageDays": 1 })),
        (
            "t-old-urgent",
            json!({ "priority": "urgent", "ageDays": 5 }),
        ),
        ("t-draft", json!({ "status": "draft" })),
        ("t-working", json!({ "status": "working" })),
        ("e-milestone", json!({ "kind": "milestone" })),
        ("t-parent", json!({})),
        ("t-child", json!({ "parent": "t-parent" })),
        (
            "t-archived",
            json!({ "archivedAt": "2026-01-01T00:00:00Z" }),
        ),
        ("t-derived", json!({ "derivedFrom": "github-pr:41" })),
        ("t-blocked", json!({ "blockedBy": ["t-working"] })),
        ("t-after-review", json!({ "blockedBy": ["t-in-review"] })),
        ("t-in-review", json!({ "status": "review" })),
        ("t-dangling", json!({ "blockedBy": ["t-nowhere"] })),
    ]);
    let got = ids(&dispatchable(log.state(), &StatusModel::default()));
    assert_eq!(
        got,
        [
            "t-old-urgent",
            "t-urgent",
            "t-low",
            "t-after-review",
            "t-child",
            "t-dangling"
        ]
    );
}

#[test]
fn a_blocker_that_frees_more_work_ranks_higher_at_equal_priority() {
    let log = board(&[
        ("t-a", json!({})),
        ("t-b", json!({})),
        ("t-c", json!({ "blockedBy": ["t-a"] })),
        ("t-d", json!({ "blockedBy": ["t-c"] })),
        ("t-e", json!({ "blockedBy": ["t-a", "t-b"] })),
    ]);
    let ranked = rank(
        log.state(),
        &StatusModel::default(),
        Weights::default(),
        NOW,
    );
    assert_eq!(
        ranked.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["t-a", "t-b"]
    );
    let a = by_id(&ranked)["t-a"];
    let unblocking = a.factors.iter().find(|f| f.key == "unblocking").unwrap();
    // t-a frees t-c outright; t-c, t-d and t-e lie downstream.
    assert_eq!(unblocking.detail, "unblocks 1 of 3 downstream tasks");
    assert!((unblocking.value - 0.5).abs() < 1e-9);
    let total: f64 = a.factors.iter().map(|f| f.contribution).sum();
    assert!(
        (total - a.score).abs() < 1e-9,
        "contributions sum to the score"
    );
}

#[test]
fn age_saturates_at_the_horizon_and_claimed_work_is_not_offered() {
    let mut log = board(&[
        ("t-ancient", json!({ "ageDays": 90 })),
        ("t-new", json!({})),
    ]);
    let ranked = rank(
        log.state(),
        &StatusModel::default(),
        Weights::default(),
        NOW,
    );
    let age = |id: &str| {
        by_id(&ranked)[id]
            .factors
            .iter()
            .find(|f| f.key == "age")
            .unwrap()
            .value
    };
    assert!((age("t-ancient") - 1.0).abs() < 1e-9);
    assert!(age("t-new").abs() < 1e-9);
    assert_eq!(ranked[0].id, "t-ancient");

    let claim = Command::Claim {
        task: "t-ancient".into(),
        holder: "s1".into(),
        writes: vec![],
    };
    log.submit("claim", "human:w", NOW, &claim).unwrap();
    let ranked = rank(
        log.state(),
        &StatusModel::default(),
        Weights::default(),
        NOW,
    );
    assert_eq!(
        ranked.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["t-new"]
    );
}

#[test]
fn zero_weights_still_give_one_order_oldest_first() {
    let log = board(&[
        ("t-b", json!({ "ageDays": 1 })),
        ("t-a", json!({ "ageDays": 2 })),
    ]);
    let zero = Weights {
        urgency: 0.0,
        unblocking: 0.0,
        age: 0.0,
    };
    let ranked = rank(log.state(), &StatusModel::default(), zero, NOW);
    assert_eq!(
        ranked.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["t-a", "t-b"]
    );
    assert!(ranked.iter().all(|r| r.score == 0.0));
}
