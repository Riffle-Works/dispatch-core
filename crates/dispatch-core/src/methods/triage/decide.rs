//! What each triage action writes (K1), and who is on duty: values in,
//! values out.

use home::model::{Fields, StatusModel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// One triage action on a task in a triage status.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum Action {
    /// Take it on: into `status` (the first backlog status, else the first
    /// unstarted one), assigned to `assignee` when given.
    Accept {
        status: Option<String>,
        assignee: Option<String>,
    },
    /// Turn it down: into the first canceled status, with the reason as a
    /// comment.
    Decline { reason: Option<String> },
    /// The same as another task: canceled, with `duplicateOf` set.
    Duplicate { of: String },
    /// Hide it from the triage queue until a time.
    Snooze {
        #[serde(rename = "untilMs")]
        until_ms: i64,
    },
}

/// The first status of a workflow type.
pub fn first(model: &StatusModel, kind: &str) -> Option<String> {
    model
        .statuses
        .iter()
        .find(|s| s.kind == kind)
        .map(|s| s.name.clone())
}

/// The fields `action` sets on a task now in `status`, or why it may not.
/// A snooze sets none: it is kept beside the board.
pub fn fields(
    model: &StatusModel,
    status: &str,
    task: &str,
    action: &Action,
) -> Result<Fields, String> {
    if model.kind_of(status) != "triage" {
        return Err(format!("`{task}` is in `{status}`, not in triage"));
    }
    let mut out = Fields::new();
    let canceled = || first(model, "canceled").ok_or("this project has no canceled status");
    match action {
        Action::Accept { status, assignee } => {
            let to = match status {
                Some(s) => model.resolve(s),
                None => first(model, "backlog")
                    .or_else(|| first(model, "unstarted"))
                    .ok_or("this project has no backlog or unstarted status")?,
            };
            if !model.has(&to) {
                return Err(format!("`{to}` is not a status of this project"));
            }
            if model.kind_of(&to) == "triage" {
                return Err("accepting moves a task out of triage".into());
            }
            out.insert("status".into(), Value::from(to));
            if let Some(who) = assignee {
                out.insert("assignee".into(), Value::from(who.clone()));
            }
        }
        Action::Decline { .. } => {
            out.insert("status".into(), Value::from(canceled()?));
        }
        Action::Duplicate { of } => {
            if of == task {
                return Err("a task is not a duplicate of itself".into());
            }
            out.insert("status".into(), Value::from(canceled()?));
            out.insert("duplicateOf".into(), Value::from(of.clone()));
        }
        Action::Snooze { .. } => {}
    }
    Ok(out)
}

/// A project's triage responsibility: one person, or several taking turns.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Duty {
    /// Who takes turns, in order.
    pub people: Vec<String>,
    /// How long each turn lasts, in days; none for one person always.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation_days: Option<u32>,
    /// When the first turn began, in ms since the epoch.
    pub start_ms: i64,
}

/// Who is on duty at `now_ms`.
pub fn on_duty(duty: &Duty, now_ms: i64) -> Option<&str> {
    let n = i64::try_from(duty.people.len()).ok().filter(|n| *n > 0)?;
    let turn = match duty.rotation_days.filter(|d| *d > 0) {
        None => 0,
        Some(days) => now_ms
            .saturating_sub(duty.start_ms)
            .div_euclid(i64::from(days) * DAY_MS)
            .rem_euclid(n),
    };
    duty.people
        .get(usize::try_from(turn).ok()?)
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn model() -> StatusModel {
        StatusModel::from_config(&json!({ "statuses": [
            { "name": "triage", "type": "triage" },
            { "name": "backlog", "type": "backlog" },
            { "name": "todo", "type": "unstarted" },
            { "name": "done", "type": "completed" },
            { "name": "canceled", "type": "canceled" }
        ] }))
        .unwrap()
    }

    fn set(action: &Value) -> Result<Value, String> {
        let action: Action = serde_json::from_value(action.clone()).unwrap();
        fields(&model(), "triage", "t-1", &action).map(|f| json!(f))
    }

    // K1, test first: each action is one command with the expected fields.
    #[test]
    fn each_action_sets_the_expected_fields() {
        assert_eq!(
            set(&json!({ "action": "accept" })),
            Ok(json!({ "status": "backlog" }))
        );
        assert_eq!(
            set(&json!({ "action": "accept", "status": "todo", "assignee": "human:bob" })),
            Ok(json!({ "status": "todo", "assignee": "human:bob" }))
        );
        assert_eq!(
            set(&json!({ "action": "decline", "reason": "won't do" })),
            Ok(json!({ "status": "canceled" }))
        );
        assert_eq!(
            set(&json!({ "action": "duplicate", "of": "t-2" })),
            Ok(json!({ "status": "canceled", "duplicateOf": "t-2" }))
        );
        assert_eq!(
            set(&json!({ "action": "snooze", "untilMs": 5 })),
            Ok(json!({}))
        );
        assert!(set(&json!({ "action": "accept", "status": "triage" })).is_err());
        assert!(set(&json!({ "action": "accept", "status": "nope" })).is_err());
        assert!(set(&json!({ "action": "duplicate", "of": "t-1" })).is_err());
        let accept = Action::Accept {
            status: None,
            assignee: None,
        };
        assert!(fields(&model(), "todo", "t-1", &accept).is_err());
    }

    #[test]
    fn the_duty_turns_over_each_rotation() {
        let duty = Duty {
            people: vec!["@ann".into(), "@bob".into()],
            rotation_days: Some(7),
            start_ms: 0,
        };
        assert_eq!(on_duty(&duty, 0), Some("@ann"));
        assert_eq!(on_duty(&duty, 7 * DAY_MS - 1), Some("@ann"));
        assert_eq!(on_duty(&duty, 7 * DAY_MS), Some("@bob"));
        assert_eq!(on_duty(&duty, 14 * DAY_MS), Some("@ann"));
        assert!(on_duty(&duty, i64::MIN).is_some());
        assert_eq!(on_duty(&Duty::default(), 0), None);
        let one = Duty {
            people: vec!["@cy".into()],
            ..Duty::default()
        };
        assert_eq!(on_duty(&one, 99 * DAY_MS), Some("@cy"));
    }
}
