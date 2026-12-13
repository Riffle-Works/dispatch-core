//! A5: each relation, and a parent's progress, as pure rules.

use sequence::{Rules, Stamp};
use serde_json::{Value, json};

use super::*;
use crate::rules::{Command, HomeRules};

struct B {
    board: Board,
    seq: u64,
}

impl B {
    fn new() -> B {
        B {
            board: Board::default(),
            seq: 0,
        }
    }

    fn run(&mut self, command: &Command) {
        self.seq += 1;
        let stamp = Stamp {
            seq: self.seq,
            at_ms: 1_794_416_400_000,
            actor: "human:a".into(),
            cid: format!("c{}", self.seq),
        };
        HomeRules::apply(&mut self.board, &stamp, command);
    }

    fn create(&mut self, id: &str, fields: Value) {
        self.run(&Command::Create {
            id: id.into(),
            fields: serde_json::from_value(fields).unwrap(),
        });
    }

    fn set(&mut self, id: &str, fields: Value) {
        self.run(&Command::Set {
            id: id.into(),
            fields: serde_json::from_value(fields).unwrap(),
            base: std::collections::BTreeMap::default(),
        });
    }

    fn get(&self, id: &str, field: &str) -> Value {
        self.board.tasks[id]
            .value(field)
            .cloned()
            .unwrap_or(Value::Null)
    }
}

#[test]
fn blocks_is_read_from_blocked_by() {
    let mut b = B::new();
    b.create("t-1", json!({ "title": "1" }));
    b.create("t-2", json!({ "title": "2", "blockedBy": ["t-1"] }));
    b.create("t-3", json!({ "title": "3", "blockedBy": ["t-1", "t-2"] }));
    assert_eq!(blocks(&b.board, "t-1"), ["t-2", "t-3"]);
    assert_eq!(blocks(&b.board, "t-3"), Vec::<String>::new());
}

#[test]
fn related_is_kept_symmetric() {
    let mut b = B::new();
    for id in ["t-1", "t-2", "t-3"] {
        b.create(id, json!({ "title": id, "relatedTo": [] }));
    }
    b.set("t-1", json!({ "relatedTo": ["t-2", "t-3"] }));
    assert_eq!(b.get("t-2", "relatedTo"), json!(["t-1"]));
    assert_eq!(b.get("t-3", "relatedTo"), json!(["t-1"]));
    b.set("t-1", json!({ "relatedTo": ["t-3"] }));
    assert_eq!(b.get("t-2", "relatedTo"), json!([]));
    assert_eq!(b.get("t-3", "relatedTo"), json!(["t-1"]));
    // Made related at creation, too.
    b.create("t-4", json!({ "title": "4", "relatedTo": ["t-2"] }));
    assert_eq!(b.get("t-2", "relatedTo"), json!(["t-4"]));
}

#[test]
fn a_duplicate_gives_its_subscribers_to_the_original() {
    let mut b = B::new();
    b.create("t-1", json!({ "title": "1", "subscribers": ["human:a"] }));
    b.create(
        "t-2",
        json!({ "title": "2", "subscribers": ["human:a", "human:b"] }),
    );
    b.set("t-2", json!({ "duplicateOf": "t-1", "status": "dropped" }));
    assert_eq!(b.get("t-1", "subscribers"), json!(["human:a", "human:b"]));
    assert_eq!(b.get("t-2", "status"), json!("dropped"));
}

#[test]
fn a_parent_reports_its_children_and_closes_when_they_are_done() {
    let model = StatusModel::default();
    let mut b = B::new();
    b.create("t-p", json!({ "title": "p", "status": "ready" }));
    b.create(
        "t-a",
        json!({ "title": "a", "parent": "t-p", "status": "landed" }),
    );
    b.create(
        "t-b",
        json!({ "title": "b", "parent": "t-p", "status": "working" }),
    );
    assert_eq!(
        progress(&b.board, &model, "t-p"),
        Some(Progress { total: 2, done: 1 })
    );
    assert_eq!(progress(&b.board, &model, "t-a"), None);
    assert_eq!(parent_to_close(&b.board, &model, "t-a"), None);
    assert_eq!(children_to_close(&b.board, &model, "t-p"), ["t-b"]);
    b.set("t-b", json!({ "status": "dropped" }));
    assert_eq!(
        parent_to_close(&b.board, &model, "t-b").as_deref(),
        Some("t-p")
    );
}

#[test]
fn the_one_pass_index_gives_what_the_per_task_reads_give() {
    let mut b = B::new();
    let model = StatusModel::default();
    b.create("t-p", json!({ "title": "p", "status": "ready" }));
    b.create("t-q", json!({ "title": "q" }));
    b.create(
        "t-a",
        json!({ "title": "a", "parent": "t-p", "status": "landed", "blockedBy": ["t-q", "t-q"] }),
    );
    b.create(
        "t-b",
        json!({ "title": "b", "parent": "t-p", "blockedBy": ["t-q", "t-a", "t-gone"] }),
    );
    b.create(
        "t-c",
        json!({ "title": "c", "parent": "t-q", "blockedBy": ["t-p"] }),
    );
    b.create(
        "t-d",
        json!({ "title": "d", "parent": "t-q", "blockedBy": ["t-q"] }),
    );
    b.run(&Command::Remove { id: "t-d".into() });
    let index = Related::of(&b.board, &model);
    for id in ["t-p", "t-q", "t-a", "t-b", "t-c", "t-d", "t-gone"] {
        assert_eq!(index.blocks(id), blocks(&b.board, id), "{id}");
        assert_eq!(index.progress(id), progress(&b.board, &model, id), "{id}");
    }
    assert_eq!(index.blocks("t-q"), ["t-a", "t-b"]);
}
