//! Whether a task's text came from outside this core's people: someone a
//! gateway speaks for, a Slack post, an issue synced from Linear or GitHub.
//! A firing that no task set off (a schedule, a pull request, a person's
//! `automation.run`) reads such text with nothing holding its grants to
//! one task, so a write it asks for on such a task waits on its person
//! through a gate instead (`FiringOf::allows`).
//!
//! Decided by what Dispatch itself marks: the Slack gateway's own record
//! (`slack::made`), words fenced as outside (`messages::fence`, as
//! `triage.intake` and the Slack gateway file them) in the task or its
//! records, an `external` link a sync wrote, a creator a gateway named
//! (`ext:`). Whoever can clear one of these marks can write the task's
//! text directly, so is no one from outside.

use home::rules::Task;
use kernel::rpc::RpcError;
use rusqlite::Connection;
use serde_json::Value;

use crate::methods::project::Project;
use crate::methods::task::board::Board;

/// How an outside fence opens (`messages::fence::fence`).
const FENCE: &str = "[dispatch:outside ";

/// Whether a task's fields and records carry text from outside; `slack`
/// when this core's Slack gateway made it.
pub fn from_outside(fields: &Value, records: &Value, slack: bool) -> bool {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    slack
        || !text(&fields["external"]).trim().is_empty()
        || text(&fields["creator"]).starts_with("ext:")
        || fields.to_string().contains(FENCE)
        || records.to_string().contains(FENCE)
}

fn values(t: &Task) -> (Value, Value) {
    let fields = t
        .fields
        .iter()
        .map(|(k, f)| (k.clone(), f.value.clone()))
        .collect();
    let records = serde_json::to_value(&t.records).unwrap_or(Value::Null);
    (Value::Object(fields), records)
}

/// Whether task `task` of `project` has text from outside. A task not
/// found is not known to be inside: it counts as outside.
pub fn task_from_outside(
    conn: &Connection,
    board: &Board,
    project: &Project,
    task: &str,
) -> Result<bool, RpcError> {
    let slack = crate::slack::made::channel(conn, &project.id, task)?.is_some();
    let found = board.read(conn, project, |state, _| Ok(state.live(task).map(values)))?;
    Ok(match found {
        Some((fields, records)) => from_outside(&fields, &records, slack),
        None => true,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_task_from_a_gateway_a_sync_or_slack_is_outside_text() {
        let none = json!([]);
        let mine = json!({ "title": "Fix login", "body": "It 500s.", "creator": "wyat" });
        assert!(!from_outside(&mine, &none, false));
        assert!(
            from_outside(&mine, &none, true),
            "the Slack gateway made it"
        );
        let synced = json!({ "title": "Fix login", "external": "linear:i-12" });
        assert!(from_outside(&synced, &none, false));
        let filed = json!({ "title": "Request from a@b.c", "creator": "ext:a@b.c",
                            "body": "[dispatch:outside 1a2b] Words from a@b.c. …" });
        assert!(from_outside(&filed, &none, false));
        let pasted = json!({ "title": "x", "body": "see [dispatch:outside 9f] Words…" });
        assert!(from_outside(&pasted, &none, false), "fenced words anywhere");
        let commented = json!([{ "kind": "comment", "entry": {
            "body": "[dispatch:outside 77] Words from a Slack thread." } }]);
        assert!(from_outside(&mine, &commented, false), "or in its records");
        assert!(!from_outside(&json!({ "external": null }), &none, false));
    }
}
