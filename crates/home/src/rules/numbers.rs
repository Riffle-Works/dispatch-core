//! The sequential `number` behind a task's `DIS-123` key.
//!
//! The home stamps it as it sequences a `Create`, so two machines never take
//! the same one (decision 5 of the Linear parity plan). A create that
//! carries a number (an import from Linear) keeps it when no live task has
//! it, and the counter moves past it. Only plain tasks are numbered: a
//! milestone, project or initiative has no key, as in Linear.

use serde_json::Value;

use crate::model::Fields;
use crate::rules::{Board, Task};

/// The oldest rules that can apply `Command::Number`.
pub const NUMBER_RULES: u32 = 6;

/// The largest number a create may carry. Linear's numbers are far below
/// it, and it keeps the counter far from overflowing.
pub const MAX_NUMBER: u64 = 1_000_000_000;

/// Whether a task of these fields gets a number.
fn numbered(kind: Option<&Value>) -> bool {
    kind.is_none_or(|k| k == "task")
}

fn taken(board: &Board, number: u64) -> bool {
    board
        .tasks
        .values()
        .any(|t| !t.removed && t.value("number").and_then(Value::as_u64) == Some(number))
        || board
            .trash
            .values()
            .any(|t| t.task.value("number").and_then(Value::as_u64) == Some(number))
}

/// The next number this board gives.
fn next(board: &mut Board) -> u64 {
    board.numbers += 1;
    while taken(board, board.numbers) {
        board.numbers += 1;
    }
    board.numbers
}

/// Put the number a new task takes in its fields.
pub(super) fn stamp(board: &mut Board, fields: &mut Fields) {
    if !numbered(fields.get("kind")) {
        return;
    }
    let asked = fields
        .get("number")
        .and_then(Value::as_u64)
        .filter(|n| (1..=MAX_NUMBER).contains(n) && !taken(board, *n));
    let number = match asked {
        Some(n) => {
            board.numbers = board.numbers.max(n);
            n
        }
        None => next(board),
    };
    fields.insert("number".into(), Value::from(number));
}

/// Whether a live task should have a number and has none: what
/// [`unnumbered`] would list, without sorting or copying.
pub fn any_unnumbered(board: &Board) -> bool {
    board.tasks.values().any(|t| {
        !t.removed && numbered(t.value("kind")) && t.value("number").is_none_or(Value::is_null)
    })
}

/// The live tasks that should have a number and have none, oldest first:
/// what `Command::Number` numbers, in this order.
pub fn unnumbered(board: &Board) -> Vec<String> {
    let created = |t: &Task| {
        t.value("created")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let mut ids: Vec<(String, String)> = board
        .tasks
        .iter()
        .filter(|(_, t)| !t.removed && numbered(t.value("kind")))
        .filter(|(_, t)| t.value("number").is_none_or(Value::is_null))
        .map(|(id, t)| (created(t), id.clone()))
        .collect();
    ids.sort();
    ids.into_iter().map(|(_, id)| id).collect()
}

/// Give each task of `unnumbered` its number, in order: `(id, number)`.
pub(super) fn backfill(board: &mut Board) -> Vec<(String, u64)> {
    unnumbered(board)
        .into_iter()
        .map(|id| (id, next(board)))
        .collect()
}

#[cfg(test)]
mod tests {
    use sequence::{Rules, Stamp};
    use serde_json::json;

    use crate::rules::{Command, HomeEvent, HomeRules};

    use super::*;

    fn run(board: &mut Board, seq: u64, actor: &str, command: &Command) -> Vec<HomeEvent> {
        let stamp = Stamp {
            seq,
            at_ms: 1_794_416_400_000 + i64::try_from(seq).unwrap(),
            actor: actor.into(),
            cid: format!("c{seq}"),
        };
        HomeRules::apply(board, &stamp, command).events
    }

    fn create(id: &str, fields: serde_json::Value) -> Command {
        Command::Create {
            id: id.into(),
            fields: serde_json::from_value(fields).unwrap(),
        }
    }

    fn number(board: &Board, id: &str) -> Option<u64> {
        board.tasks[id].value("number").and_then(Value::as_u64)
    }

    #[test]
    fn creates_from_two_machines_get_consecutive_numbers() {
        let mut board = Board::default();
        // Two edges each minted an id offline; the home sequences both.
        run(
            &mut board,
            1,
            "human:alice",
            &create("t-a", json!({ "title": "A" })),
        );
        run(
            &mut board,
            2,
            "human:bob",
            &create("t-b", json!({ "title": "B" })),
        );
        assert_eq!(number(&board, "t-a"), Some(1));
        assert_eq!(number(&board, "t-b"), Some(2));
    }

    #[test]
    fn an_imported_number_is_kept_and_the_counter_moves_past_it() {
        let mut board = Board::default();
        run(
            &mut board,
            1,
            "import",
            &create("t-l", json!({ "title": "L", "number": 40 })),
        );
        run(
            &mut board,
            2,
            "human:a",
            &create("t-n", json!({ "title": "N" })),
        );
        assert_eq!(number(&board, "t-l"), Some(40));
        assert_eq!(number(&board, "t-n"), Some(41));
        // A number someone already has is not taken twice.
        run(
            &mut board,
            3,
            "import",
            &create("t-d", json!({ "title": "D", "number": 40 })),
        );
        assert_eq!(number(&board, "t-d"), Some(42));
        // A number past the cap is not kept.
        let huge = json!({ "title": "H", "number": u64::MAX });
        run(&mut board, 4, "import", &create("t-h", huge));
        assert_eq!(number(&board, "t-h"), Some(43));
    }

    #[test]
    fn a_set_never_moves_a_number() {
        let mut board = Board::default();
        run(&mut board, 1, "a", &create("t-1", json!({ "title": "T" })));
        let set = Command::Set {
            id: "t-1".into(),
            fields: serde_json::from_value(json!({ "number": 9 })).unwrap(),
            base: std::collections::BTreeMap::default(),
        };
        run(&mut board, 2, "a", &set);
        assert_eq!(number(&board, "t-1"), Some(1));
    }

    #[test]
    fn containers_get_no_number() {
        let mut board = Board::default();
        run(
            &mut board,
            1,
            "a",
            &create("e-1", json!({ "title": "M", "kind": "milestone" })),
        );
        run(
            &mut board,
            2,
            "a",
            &create("t-1", json!({ "title": "T", "kind": "task" })),
        );
        assert_eq!(number(&board, "e-1"), None);
        assert_eq!(number(&board, "t-1"), Some(1));
    }

    #[test]
    fn number_backfills_old_tasks_oldest_first() {
        let mut board = Board::default();
        run(
            &mut board,
            1,
            "a",
            &create(
                "t-z",
                json!({ "title": "Z", "created": "2026-01-01T00:00:00Z" }),
            ),
        );
        // A board from before keys: drop the stamped numbers.
        for t in board.tasks.values_mut() {
            t.fields.remove("number");
        }
        board.numbers = 0;
        run(
            &mut board,
            2,
            "a",
            &create(
                "t-y",
                json!({ "title": "Y", "created": "2025-01-01T00:00:00Z" }),
            ),
        );
        board.tasks.get_mut("t-y").unwrap().fields.remove("number");
        board.numbers = 0;
        assert_eq!(unnumbered(&board), ["t-y", "t-z"]);
        let events = run(&mut board, 3, "a", &Command::Number {});
        assert_eq!(events.len(), 2);
        assert_eq!(number(&board, "t-y"), Some(1));
        assert_eq!(number(&board, "t-z"), Some(2));
        assert_eq!(run(&mut board, 4, "a", &Command::Number {}).len(), 0);
        assert_eq!(Command::Number {}.rules(), NUMBER_RULES);
    }
}
