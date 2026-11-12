//! Boards for the unit tests, written as task fields.

use home::model::{StatusModel, defaults};
use home::{Board, FieldState, Task};
use serde_json::{Value, json};

use crate::index::Plan;
use crate::settings::Settings;

/// The day every fixture plans on, and a moment on it.
pub const TODAY: &str = "2026-10-26";
pub const NOW_MS: i64 = 1_793_016_000_000; // 2026-10-26T12:00:00Z

/// A board of tasks, each `{id, …fields}` over the defaults. `created` and
/// `updated` default to the fixture's day.
pub fn board(tasks: &[Value]) -> Board {
    let model = StatusModel::default();
    let mut board = Board::default();
    for t in tasks {
        let mut fields = defaults(&model);
        fields.insert("created".into(), json!("2026-10-01T09:00:00.000Z"));
        fields.insert("updated".into(), json!("2026-10-26T09:00:00.000Z"));
        let id = t["id"].as_str().unwrap().to_owned();
        for (k, v) in t.as_object().unwrap() {
            if k != "id" {
                fields.insert(k.clone(), v.clone());
            }
        }
        let task = Task {
            fields: fields
                .into_iter()
                .map(|(k, value)| {
                    let state = FieldState {
                        value,
                        rev: 1,
                        actor: "test".into(),
                    };
                    (k, state)
                })
                .collect(),
            records: Vec::new(),
            removed: false,
        };
        board.tasks.insert(id, task);
    }
    board
}

pub fn plan_with(tasks: &[Value], settings: Settings) -> Plan {
    Plan::new(
        &board(tasks),
        &StatusModel::default(),
        settings,
        TODAY.into(),
        NOW_MS,
    )
}

pub fn plan(tasks: &[Value]) -> Plan {
    plan_with(tasks, Settings::default())
}

/// A started project `p` led by `human:lead`, and its milestone `m` due in
/// `days` with "Done means" set.
pub fn project_and_milestone(days: i64) -> Vec<Value> {
    vec![
        json!({ "id": "p", "title": "Orion", "kind": "project", "status": "working",
                "assignee": "human:lead" }),
        json!({ "id": "m", "title": "Beta", "kind": "milestone", "parent": "p",
                "dueDate": crate::dates::add(TODAY, days).unwrap(),
                "body": "Done means: shipped to everyone" }),
    ]
}
