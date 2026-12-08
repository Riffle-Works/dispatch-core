//! The label registry (D1): names unique among siblings, groups that hold
//! labels, single-select groups replacing their siblings, and merging two
//! labels by relabelling.

use home::collection::Why;
use home::labels::{apply, named, relabel};
use home::{Ack, Command, HomeRules, Refusal};
use sequence::Sequencer;
use serde_json::{Value, json};

struct Line {
    log: Sequencer<HomeRules>,
    n: i64,
}

impl Line {
    fn new() -> Line {
        Line {
            log: Sequencer::in_memory().unwrap(),
            n: 0,
        }
    }

    fn put(&mut self, id: &str, value: Value) -> Ack {
        let mut op = json!({ "op": "put" });
        op["value"] = value;
        self.op(id, op)
    }

    fn op(&mut self, id: &str, op: Value) -> Ack {
        self.n += 1;
        let command = Command::Collection {
            kind: "label".into(),
            id: id.into(),
            op,
        };
        self.log
            .submit(&format!("c{}", self.n), "human:w", self.n, &command)
            .unwrap()
            .ack
    }
}

fn why(ack: &Ack) -> Option<Why> {
    match ack {
        Ack::Refused(Refusal::Collection { cause, .. }) => Some(*cause),
        _ => None,
    }
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn seeded() -> Line {
    let mut line = Line::new();
    for (id, value) in [
        (
            "g-size",
            json!({ "name": "Size", "group": true, "exclusive": true }),
        ),
        (
            "l-s",
            json!({ "name": "Small", "parent": "g-size", "color": "#00ff00" }),
        ),
        ("l-l", json!({ "name": "Large", "parent": "g-size" })),
        ("g-area", json!({ "name": "Area", "group": true })),
        ("l-ui", json!({ "name": "UI", "parent": "g-area" })),
        ("l-api", json!({ "name": "API", "parent": "g-area" })),
        (
            "l-bug",
            json!({ "name": "Bug", "description": "Something broke" }),
        ),
    ] {
        assert_eq!(why(&line.put(id, value.clone())), None, "{id}");
    }
    line
}

#[test]
fn a_label_from_a_single_select_group_replaces_its_siblings() {
    let line = seeded();
    let board = line.log.state();
    let now = apply(
        board,
        &strings(&["Small", "bug"]),
        &strings(&["large"]),
        &[],
    );
    assert_eq!(now, ["bug", "Large"]);
    // A multi-select group keeps both.
    let both = apply(board, &strings(&["UI"]), &strings(&["api"]), &[]);
    assert_eq!(both, ["UI", "API"]);
    // Unregistered names pass through; removal ignores case.
    let free = apply(
        board,
        &strings(&["Bug", "later"]),
        &strings(&["new"]),
        &strings(&["BUG"]),
    );
    assert_eq!(free, ["later", "new"]);
    assert_eq!(named(board, "small").map(|(id, _)| id), Some("l-s"));
    assert!(named(board, "size").is_none(), "a group is not a label");
}

#[test]
fn merging_relabels_once_in_place() {
    assert_eq!(
        relabel(&strings(&["a", "Bug", "c"]), "bug", "Defect"),
        Some(strings(&["a", "Defect", "c"]))
    );
    assert_eq!(
        relabel(&strings(&["Defect", "bug"]), "bug", "defect"),
        Some(strings(&["Defect"]))
    );
    assert_eq!(relabel(&strings(&["a"]), "bug", "Defect"), None);
}

#[test]
fn the_registry_keeps_names_unique_among_siblings_and_groups_flat() {
    let mut line = seeded();
    let refused = [
        ("x1", json!({ "name": "bug" }), Why::Conflict),
        ("x2", json!({ "name": "" }), Why::Invalid),
        ("x3", json!({ "name": "a,b" }), Why::Invalid),
        (
            "x4",
            json!({ "name": "Tiny", "parent": "g-none" }),
            Why::Invalid,
        ),
        (
            "x5",
            json!({ "name": "Tiny", "parent": "l-bug" }),
            Why::Invalid,
        ),
        (
            "x6",
            json!({ "name": "Sub", "group": true, "parent": "g-area" }),
            Why::Invalid,
        ),
        (
            "x7",
            json!({ "name": "Odd", "exclusive": true }),
            Why::Invalid,
        ),
        ("x8", json!({ "name": "Odd", "color": "" }), Why::Invalid),
    ];
    for (id, value, expected) in refused {
        assert_eq!(why(&line.put(id, value.clone())), Some(expected), "{value}");
    }
    // The same name in another group is fine.
    assert_eq!(
        why(&line.put("l-bug2", json!({ "name": "Bug", "parent": "g-area" }))),
        None
    );
    // A group that holds labels can neither go nor stop being a group.
    assert_eq!(
        why(&line.op("g-size", json!({ "op": "remove" }))),
        Some(Why::Conflict)
    );
    assert_eq!(
        why(&line.op(
            "g-size",
            json!({ "op": "patch", "fields": { "group": false, "exclusive": false } })
        )),
        Some(Why::Conflict)
    );
    line.op("l-s", json!({ "op": "remove" }));
    line.op("l-l", json!({ "op": "remove" }));
    assert_eq!(why(&line.op("g-size", json!({ "op": "remove" }))), None);
}
