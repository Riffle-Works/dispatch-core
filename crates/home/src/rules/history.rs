//! History from the log: a pure fold that replays a project's commands and
//! says, for every task, who changed which field when, from what to what,
//! with records appended and tasks trashed, restored or removed. What feeds
//! the activity timeline (`task.history`), the audit log (`audit.list`) and
//! time in status.

use schemars::JsonSchema;
use sequence::{Rules, Stamp};
use serde::Serialize;
use serde_json::Value;

use crate::rules::{Board, Command, HomeEvent, HomeRules, Record};

/// One command from the log, as the fold reads it.
#[derive(Debug, Clone)]
pub struct Logged {
    pub at_ms: i64,
    pub actor: String,
    pub cid: String,
    pub command: Command,
}

/// One change to one task.
#[derive(Debug, Clone, PartialEq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// The board seq it happened at.
    pub seq: u64,
    pub at_ms: i64,
    pub actor: String,
    pub task: String,
    /// `created`, `set`, `record`, `removed` or `restored`.
    pub what: String,
    /// The field set, for `set`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// What the field held before (`set`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<Value>,
    /// What it holds after (`set`), or every field (`created`, `restored`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<Value>,
    /// The record appended (`record`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
}

/// Fields whose changes are noise in a history.
const QUIET: &[&str] = &["updated"];

fn change(stamp: &Stamp, task: &str, what: &str) -> Change {
    Change {
        seq: stamp.seq,
        at_ms: stamp.at_ms,
        actor: stamp.actor.clone(),
        task: task.to_owned(),
        what: what.to_owned(),
        field: None,
        old: None,
        new: None,
        record: None,
    }
}

/// Every task change the commands make, in order, replayed from an empty
/// board.
pub fn fold(log: impl IntoIterator<Item = Logged>) -> Vec<Change> {
    let mut board = Board::default();
    // The same board one command behind: what a change's old values are read
    // from. The rules are deterministic, so applying each command to it too
    // keeps it exact without copying the board for every command.
    let mut before = Board::default();
    let mut head = 0;
    let mut out = Vec::new();
    for entry in log {
        let stamp = Stamp {
            seq: head + 1,
            at_ms: entry.at_ms,
            actor: entry.actor,
            cid: entry.cid,
        };
        let outcome = HomeRules::apply(&mut board, &stamp, &entry.command);
        if outcome.changed {
            head = stamp.seq;
            for event in outcome.events {
                changes_of(&before, &stamp, event, &mut out);
            }
        }
        HomeRules::apply(&mut before, &stamp, &entry.command);
    }
    out
}

fn changes_of(before: &Board, stamp: &Stamp, event: HomeEvent, out: &mut Vec<Change>) {
    match event {
        HomeEvent::Created { id, fields, .. } => {
            let restored = before.trash.contains_key(&id);
            let mut c = change(stamp, &id, if restored { "restored" } else { "created" });
            c.new = Some(Value::Object(fields.into_iter().collect()));
            out.push(c);
        }
        HomeEvent::Changed { id, fields, .. } => {
            for (field, value) in fields {
                if QUIET.contains(&field.as_str()) {
                    continue;
                }
                let mut c = change(stamp, &id, "set");
                c.old = before.tasks.get(&id).and_then(|t| t.value(&field)).cloned();
                c.field = Some(field);
                c.new = Some(value);
                out.push(c);
            }
        }
        HomeEvent::Appended { id, record } => {
            let mut c = change(stamp, &id, "record");
            c.record = Some(record);
            out.push(c);
        }
        HomeEvent::Removed { id, .. } => out.push(change(stamp, &id, "removed")),
        _ => {}
    }
}

/// How long a task spent in one status, summed over every stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InStatus {
    pub status: String,
    pub ms: i64,
}

/// Time in each status for the task whose changes are `changes` (in order),
/// up to `now_ms`, in the order statuses were first entered.
pub fn time_in_status(changes: &[Change], now_ms: i64) -> Vec<InStatus> {
    let mut out: Vec<InStatus> = Vec::new();
    let mut current: Option<(String, i64)> = None;
    let enter = |out: &mut Vec<InStatus>,
                 current: &mut Option<(String, i64)>,
                 next: Option<(String, i64)>| {
        if let Some((status, since)) = current.take() {
            let until = next.as_ref().map_or(now_ms, |(_, at)| *at);
            match out.iter_mut().find(|s| s.status == status) {
                Some(s) => s.ms += until - since,
                None => out.push(InStatus {
                    status,
                    ms: until - since,
                }),
            }
        }
        *current = next;
    };
    for c in changes {
        let status = match c.what.as_str() {
            "created" | "restored" => c
                .new
                .as_ref()
                .and_then(|f| f.get("status"))
                .and_then(Value::as_str),
            "set" if c.field.as_deref() == Some("status") => c.new.as_ref().and_then(Value::as_str),
            "removed" => {
                enter(&mut out, &mut current, None);
                continue;
            }
            _ => continue,
        };
        if let Some(status) = status {
            enter(&mut out, &mut current, Some((status.to_owned(), c.at_ms)));
        }
    }
    enter(&mut out, &mut current, None);
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const T0: i64 = 1_794_416_400_000;
    const H: i64 = 60 * 60 * 1000;

    fn logged(at_ms: i64, actor: &str, command: Command) -> Logged {
        Logged {
            at_ms,
            actor: actor.into(),
            cid: format!("c{at_ms}"),
            command,
        }
    }

    fn fields(v: Value) -> crate::model::Fields {
        serde_json::from_value(v).unwrap()
    }

    fn seeded() -> Vec<Change> {
        fold([
            logged(
                T0,
                "human:a",
                Command::Create {
                    id: "t-1".into(),
                    fields: fields(json!({ "title": "T", "status": "ready" })),
                },
            ),
            logged(
                T0 + H,
                "human:b",
                Command::Set {
                    id: "t-1".into(),
                    fields: fields(json!({ "status": "working", "title": "T2" })),
                    base: std::collections::BTreeMap::default(),
                },
            ),
            logged(
                T0 + 2 * H,
                "human:b",
                Command::Append {
                    id: "t-1".into(),
                    kind: "comment".into(),
                    entry: json!("hi"),
                },
            ),
            // Refused: changes nothing, leaves no history.
            logged(
                T0 + 2 * H,
                "human:c",
                Command::Set {
                    id: "t-9".into(),
                    fields: fields(json!({ "title": "x" })),
                    base: std::collections::BTreeMap::default(),
                },
            ),
            logged(
                T0 + 4 * H,
                "human:a",
                Command::Set {
                    id: "t-1".into(),
                    fields: fields(json!({ "status": "landed" })),
                    base: std::collections::BTreeMap::default(),
                },
            ),
        ])
    }

    #[test]
    fn a_seeded_log_gives_who_changed_what_and_when() {
        let h = seeded();
        let what: Vec<(&str, Option<&str>, &str)> = h
            .iter()
            .map(|c| (c.what.as_str(), c.field.as_deref(), c.actor.as_str()))
            .collect();
        assert_eq!(
            what,
            [
                ("created", None, "human:a"),
                ("set", Some("status"), "human:b"),
                ("set", Some("title"), "human:b"),
                ("record", None, "human:b"),
                ("set", Some("status"), "human:a"),
            ]
        );
        assert_eq!(h[1].old, Some(json!("ready")));
        assert_eq!(h[1].new, Some(json!("working")));
        assert_eq!(h[4].seq, 4);
    }

    #[test]
    fn time_in_status_sums_each_stay() {
        let h = seeded();
        assert_eq!(
            time_in_status(&h, T0 + 10 * H),
            [
                InStatus {
                    status: "ready".into(),
                    ms: H
                },
                InStatus {
                    status: "working".into(),
                    ms: 3 * H
                },
                InStatus {
                    status: "landed".into(),
                    ms: 6 * H
                },
            ]
        );
    }
}
