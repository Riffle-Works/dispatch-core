//! A3: removed then restored, a task is unchanged; past thirty days it is
//! purged; archiving and closing stale work are pure functions of the board
//! and today.

use sequence::{Rules, Stamp};
use serde_json::{Value, json};

use super::*;
use crate::rules::{Command, HomeRules, iso};

const DAY: i64 = DAY_MS;
const START: i64 = 1_794_416_400_000;

fn run(board: &mut Board, seq: u64, at_ms: i64, command: &Command) -> Ack {
    let stamp = Stamp {
        seq,
        at_ms,
        actor: "human:a".into(),
        cid: format!("c{seq}"),
    };
    HomeRules::apply(board, &stamp, command).ack
}

fn create(board: &mut Board, seq: u64, at_ms: i64, id: &str, fields: Value) {
    let fields = serde_json::from_value(fields).unwrap();
    run(
        board,
        seq,
        at_ms,
        &Command::Create {
            id: id.into(),
            fields,
        },
    );
}

#[test]
fn a_trashed_task_comes_back_unchanged() {
    let mut board = Board::default();
    create(&mut board, 1, START, "t-1", json!({ "title": "T" }));
    run(
        &mut board,
        2,
        START,
        &Command::Append {
            id: "t-1".into(),
            kind: "comment".into(),
            entry: json!("hi"),
        },
    );
    let before = board.tasks["t-1"].clone();
    run(
        &mut board,
        3,
        START + DAY,
        &Command::Trash { id: "t-1".into() },
    );
    assert!(board.live("t-1").is_none());
    assert_eq!(list(&board)[0].id, "t-1");
    // Its id is not given to another task while it is in the trash.
    create(
        &mut board,
        4,
        START + DAY,
        "t-1",
        json!({ "title": "Other" }),
    );
    assert!(board.trash.contains_key("t-1"));
    run(
        &mut board,
        5,
        START + 2 * DAY,
        &Command::Restore { id: "t-1".into() },
    );
    assert_eq!(board.tasks["t-1"], before);
    assert!(board.trash.is_empty());
}

#[test]
fn the_trash_is_purged_after_thirty_days() {
    let mut board = Board::default();
    create(&mut board, 1, START, "t-1", json!({ "title": "T" }));
    run(&mut board, 2, START, &Command::Trash { id: "t-1".into() });
    let day29 = START + 29 * DAY;
    let ack = run(
        &mut board,
        3,
        day29,
        &Command::Purge {
            before_ms: purge_before(day29),
        },
    );
    assert!(matches!(ack, Ack::Applied { seq: 2, .. }), "{ack:?}");
    let day31 = START + 31 * DAY;
    run(
        &mut board,
        3,
        day31,
        &Command::Purge {
            before_ms: purge_before(day31),
        },
    );
    assert!(board.trash.is_empty());
    assert!(board.tasks["t-1"].removed);
    let ack = run(&mut board, 4, day31, &Command::Restore { id: "t-1".into() });
    assert!(matches!(ack, Ack::Refused(Refusal::UnknownTask { .. })));
}

#[test]
fn archive_and_stale_rules_read_the_board_and_today() {
    let model = StatusModel::default();
    let mut board = Board::default();
    let old = iso(START);
    create(
        &mut board,
        1,
        START,
        "t-done",
        json!({ "title": "d", "status": "landed", "updated": old }),
    );
    create(
        &mut board,
        2,
        START,
        "t-open",
        json!({ "title": "o", "status": "ready", "updated": old }),
    );
    create(
        &mut board,
        3,
        START,
        "t-work",
        json!({ "title": "w", "status": "working", "updated": old }),
    );
    let soon = START + 5 * DAY;
    assert_eq!(to_archive(&board, &model, soon, 7).len(), 0);
    let later = START + 8 * DAY;
    assert_eq!(to_archive(&board, &model, later, 7), ["t-done"]);
    assert_eq!(to_close_stale(&board, &model, later, 7), ["t-open"]);
}
