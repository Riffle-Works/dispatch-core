//! `SetMany`: the same fields on many tasks, all or none. One task that does
//! not exist refuses the whole batch before anything changes.

use std::collections::BTreeMap;

use crate::model::Fields;
use crate::rules::{Ack, Refusal, Step, applied, head};

/// The oldest rules that can apply `Command::SetMany`.
pub const SET_MANY_RULES: u32 = 6;

impl Step<'_> {
    pub(super) fn set_many(&mut self, ids: &[String], fields: &Fields) -> Ack {
        if let Some(missing) = ids.iter().find(|id| self.board.live(id).is_none()) {
            return Ack::Refused(Refusal::UnknownTask {
                id: missing.clone(),
            });
        }
        let none = BTreeMap::new();
        for id in ids {
            // With no base nothing is stale, so each set applies or is a
            // no-op; neither refuses.
            self.set(id, fields, &none);
        }
        if self.events.is_empty() {
            applied(head(self.stamp))
        } else {
            applied(self.stamp.seq)
        }
    }
}

#[cfg(test)]
mod tests {
    use sequence::{Rules, Stamp};
    use serde_json::{Value, json};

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

    fn board() -> Board {
        let mut board = Board::default();
        for (n, id) in ["t-1", "t-2"].into_iter().enumerate() {
            let fields =
                serde_json::from_value(json!({ "title": id, "priority": "none" })).unwrap();
            run(
                &mut board,
                n as u64 + 1,
                &Command::Create {
                    id: id.into(),
                    fields,
                },
            );
        }
        board
    }

    fn many(ids: &[&str]) -> Command {
        Command::SetMany {
            ids: ids.iter().map(|s| (*s).to_owned()).collect(),
            fields: serde_json::from_value(json!({ "priority": "high" })).unwrap(),
        }
    }

    fn priority(board: &Board, id: &str) -> Value {
        board.tasks[id].value("priority").cloned().unwrap()
    }

    #[test]
    fn one_unknown_task_refuses_the_batch_and_changes_nothing() {
        let mut board = board();
        let before = board.clone();
        let ack = run(&mut board, 3, &many(&["t-1", "t-9", "t-2"]));
        assert_eq!(ack, Ack::Refused(Refusal::UnknownTask { id: "t-9".into() }));
        assert_eq!(board, before);
    }

    #[test]
    fn every_task_gets_the_fields() {
        let mut board = board();
        let ack = run(&mut board, 3, &many(&["t-1", "t-2"]));
        assert!(matches!(ack, Ack::Applied { seq: 3, .. }), "{ack:?}");
        assert_eq!(priority(&board, "t-1"), "high");
        assert_eq!(priority(&board, "t-2"), "high");
        assert_eq!(many(&[]).rules(), SET_MANY_RULES);
    }
}
