//! How far a container is: its tasks counted, and their estimates summed.

use schemars::JsonSchema;
use serde::Serialize;

use crate::index::Item;

/// Counts over a set of tasks. Canceled tasks leave the scope; triage tasks
/// are open, and an open one with nobody on it is also unassigned.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub total: usize,
    pub completed: usize,
    pub canceled: usize,
    /// `total - canceled`.
    pub scope: usize,
    pub open: usize,
    pub open_unassigned: usize,
    pub open_triage: usize,
    pub points: Points,
}

/// Estimates summed over the same tasks.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Points {
    /// Estimated points of every task not canceled.
    pub scope: f64,
    pub done: f64,
    pub open: f64,
    /// Open tasks with no estimate.
    pub unestimated: usize,
}

pub fn progress_of(tasks: &[&Item]) -> Progress {
    let mut p = Progress {
        total: tasks.len(),
        ..Progress::default()
    };
    for task in tasks {
        let points = task.estimate.unwrap_or(0.0);
        match task.state.as_str() {
            "completed" => {
                p.completed += 1;
                p.points.done += points;
            }
            "canceled" => p.canceled += 1,
            _ => {}
        }
        if task.state != "canceled" {
            p.points.scope += points;
        }
        if !task.is_open() {
            continue;
        }
        p.open += 1;
        p.points.open += points;
        if task.estimate.is_none() {
            p.points.unestimated += 1;
        }
        if task.assignee.is_none() {
            p.open_unassigned += 1;
        }
        if task.state == "triage" {
            p.open_triage += 1;
        }
    }
    p.scope = p.total - p.canceled;
    p
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fixture::plan;
    use home::model::StatusModel;

    /// Ported from the old fixture: canceled tasks leave the scope, a triage
    /// task counts as open and, with nobody on it, unassigned.
    #[test]
    fn canceled_leave_scope_and_triage_counts_as_unassigned() {
        let board = crate::fixture::board(&[
            json!({ "id": "m", "kind": "milestone" }),
            json!({ "id": "a", "parent": "m", "status": "landed", "estimate": 3 }),
            json!({ "id": "b", "parent": "m", "status": "dropped", "estimate": 5 }),
            json!({ "id": "c", "parent": "m", "status": "ready", "assignee": "human:x",
                    "estimate": 2 }),
            json!({ "id": "d", "parent": "m", "status": "Triage" }),
        ]);
        let model = StatusModel::from_config(&json!({ "statuses": [
            { "name": "Triage", "type": "triage" }, "ready", "landed", "dropped"
        ]}))
        .unwrap();
        let plan = crate::index::Plan::new(
            &board,
            &model,
            crate::settings::Settings::default(),
            crate::fixture::TODAY.into(),
            crate::fixture::NOW_MS,
        );
        let p = progress_of(&plan.tasks_in("m"));
        assert_eq!(
            (p.total, p.completed, p.canceled, p.scope, p.open),
            (4, 1, 1, 3, 2)
        );
        assert_eq!((p.open_unassigned, p.open_triage), (1, 1));
        assert_eq!(
            (p.points.scope, p.points.done, p.points.open),
            (5.0, 3.0, 2.0)
        );
        assert_eq!(p.points.unestimated, 1);
    }

    #[test]
    fn sub_tasks_count_toward_the_milestone_above_their_parent() {
        let plan = plan(&[
            json!({ "id": "m", "kind": "milestone" }),
            json!({ "id": "a", "parent": "m" }),
            json!({ "id": "a1", "parent": "a" }),
            json!({ "id": "x" }),
        ]);
        assert_eq!(progress_of(&plan.tasks_in("m")).total, 2);
        assert_eq!(progress_of(&plan.tasks_in("nothing")), Progress::default());
    }
}
