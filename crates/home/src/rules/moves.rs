//! Moving a task to another project. The other project `Adopt`s it: a
//! create that keeps its comments and records and stamps a new number, with
//! the old key in `movedFrom`. This project then marks it `MovedOut`: a
//! tombstone that says where it went, so the old id and key still lead to
//! it. Which tasks go and how their links map is decided by the caller.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Fields;
use crate::rules::{Ack, HomeEvent, Record, Refusal, ReleaseReason, Step, Task, applied};

/// The oldest rules that can apply `Adopt` and `MovedOut`.
pub const MOVE_RULES: u32 = 6;

/// Where a moved task went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MovedTo {
    pub project: String,
    pub id: String,
    /// Its number here, so its old key still finds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
}

/// The tombstone of a task that moved, by its id or its old number here.
pub fn moved<'b>(board: &'b crate::rules::Board, key: &str, text: &str) -> Option<&'b MovedTo> {
    if let Some(to) = board.moved.get(text) {
        return Some(to);
    }
    let (asked, number) = crate::model::keys::parse_key(text)?;
    if !asked.eq_ignore_ascii_case(key) {
        return None;
    }
    board.moved.values().find(|m| m.number == Some(number))
}

impl Step<'_> {
    /// A create carrying the task's records. The id is renamed if taken, as
    /// for any create.
    pub(super) fn adopt(&mut self, asked: &str, fields: &Fields, records: &[Record]) -> Ack {
        let ack = self.create(asked, fields);
        let id = match &ack {
            Ack::Applied {
                renamed: Some(id), ..
            } => id.clone(),
            _ => asked.to_owned(),
        };
        if let Some(task) = self.board.tasks.get_mut(&id) {
            task.records = records.to_vec();
        }
        for record in records {
            self.events.push(HomeEvent::Appended {
                id: id.clone(),
                record: record.clone(),
            });
        }
        ack
    }

    pub(super) fn moved_out(&mut self, id: &str, to: &MovedTo) -> Ack {
        if self.board.live(id).is_none() {
            return Ack::Refused(Refusal::UnknownTask { id: id.to_owned() });
        }
        let number = self
            .board
            .tasks
            .get(id)
            .and_then(|t| t.value("number"))
            .and_then(Value::as_u64);
        self.board.tasks.insert(
            id.to_owned(),
            Task {
                removed: true,
                ..Task::default()
            },
        );
        self.board.moved.insert(
            id.to_owned(),
            MovedTo {
                number: to.number.or(number),
                ..to.clone()
            },
        );
        self.events.push(HomeEvent::Removed {
            id: id.to_owned(),
            rev: self.stamp.seq,
        });
        if let Some(claim) = self.board.claims.remove(id) {
            self.events.push(HomeEvent::ClaimReleased {
                task: id.to_owned(),
                holder: claim.holder,
                reason: ReleaseReason::Removed,
                rev: self.stamp.seq,
            });
        }
        applied(self.stamp.seq)
    }
}

#[cfg(test)]
mod tests {
    use sequence::{Rules, Stamp};
    use serde_json::json;

    use crate::rules::{Board, Command, HomeRules};

    use super::*;

    fn run(board: &mut Board, seq: u64, command: &Command) -> Ack {
        let stamp = Stamp {
            seq,
            at_ms: 1_794_416_400_000,
            actor: "human:a".into(),
            cid: format!("c{seq}"),
        };
        HomeRules::apply(board, &stamp, command).ack
    }

    #[test]
    fn a_moved_task_keeps_its_records_and_leaves_a_forwarding_tombstone() {
        let (mut from, mut to) = (Board::default(), Board::default());
        let fields: Fields = serde_json::from_value(json!({ "title": "T" })).unwrap();
        run(
            &mut from,
            1,
            &Command::Create {
                id: "t-1".into(),
                fields: fields.clone(),
            },
        );
        run(
            &mut from,
            2,
            &Command::Append {
                id: "t-1".into(),
                kind: "comment".into(),
                entry: json!("hi"),
            },
        );
        // The other project already has a task, so the moved one is its 2.
        run(
            &mut to,
            1,
            &Command::Create {
                id: "t-0".into(),
                fields: fields.clone(),
            },
        );
        let records = from.tasks["t-1"].records.clone();
        let mut carried = fields.clone();
        carried.insert("movedFrom".into(), json!(["DEM-1"]));
        run(
            &mut to,
            2,
            &Command::Adopt {
                id: "t-1".into(),
                fields: carried,
                records: records.clone(),
            },
        );
        assert_eq!(to.tasks["t-1"].records, records);
        assert_eq!(to.tasks["t-1"].value("number"), Some(&json!(2)));

        let dest = MovedTo {
            project: "p-to".into(),
            id: "t-1".into(),
            number: None,
        };
        run(
            &mut from,
            3,
            &Command::MovedOut {
                id: "t-1".into(),
                to: dest,
            },
        );
        assert!(from.live("t-1").is_none());
        assert_eq!(moved(&from, "DEM", "DEM-1").unwrap().project, "p-to");
        assert_eq!(moved(&from, "DEM", "t-1").unwrap().id, "t-1");
        assert!(moved(&from, "DEM", "DEM-2").is_none());
    }
}
