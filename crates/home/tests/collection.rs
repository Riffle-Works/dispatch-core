//! Step C0 of the Linear parity plan: one `Collection` command carries every
//! new kind of record (labels, people, cycles, views, ...). The seam routes
//! each op to its kind's pure rules, keeps the items on the board, refuses
//! what the kind refuses, and announces each change as `collection.changed`.

use std::collections::BTreeMap;

use home::collection::{self, COLLECTION_RULES, Why};
use home::model::{Fields, StatusModel, validate};
use home::{Ack, Command, HomeEvent, HomeRules, Refusal};
use sequence::Sequencer;
use serde_json::{Value, json};

const ALICE: &str = "human:alice";

struct Line {
    log: Sequencer<HomeRules>,
    events: Vec<HomeEvent>,
    n: i64,
}

impl Line {
    fn new() -> Line {
        Line {
            log: Sequencer::in_memory().unwrap(),
            events: Vec::new(),
            n: 0,
        }
    }

    fn send(&mut self, command: &Command) -> Ack {
        self.n += 1;
        let out = self
            .log
            .submit(&format!("c{}", self.n), ALICE, 1_000 + self.n, command)
            .unwrap();
        self.events.extend(out.events);
        out.ack
    }

    fn op(&mut self, kind: &str, id: &str, op: Value) -> Ack {
        self.send(&Command::Collection {
            kind: kind.into(),
            id: id.into(),
            op,
        })
    }

    fn value(&self, kind: &str, id: &str) -> Value {
        self.log.state().collections[kind][id].value.clone()
    }
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

fn why(ack: &Ack) -> Why {
    match ack {
        Ack::Refused(Refusal::Collection { cause, .. }) => *cause,
        other => panic!("not a collection refusal: {other:?}"),
    }
}

#[test]
fn every_lane_kind_is_registered_once() {
    let names: Vec<&str> = collection::kinds().map(|k| k.name).collect();
    for kind in [
        "label",
        "person",
        "cycle",
        "update",
        "initiative",
        "view",
        "template",
        "customer",
        "release",
    ] {
        assert_eq!(
            names.iter().filter(|n| **n == kind).count(),
            1,
            "{kind} in {names:?}"
        );
    }
}

#[test]
fn a_put_stores_the_item_and_announces_it() {
    let mut line = Line::new();
    let ack = line.op(
        "label",
        "l-1",
        json!({ "op": "put", "value": { "name": "bug" } }),
    );
    assert_eq!(ack, applied(1));
    assert_eq!(line.value("label", "l-1"), json!({ "name": "bug" }));
    let item = &line.log.state().collections["label"]["l-1"];
    assert_eq!((item.rev, item.actor.as_str()), (1, ALICE));
    assert!(matches!(
        &line.events[..],
        [HomeEvent::Collection { kind, id, item }]
            if kind == "label" && id == "l-1" && item.rev == 1 && !item.removed
    ));
}

#[test]
fn the_event_is_named_collection_changed() {
    let mut line = Line::new();
    line.op("customer", "c-1", json!({ "op": "put", "value": {} }));
    let event = serde_json::to_value(&line.events[0]).unwrap();
    assert_eq!(event["type"], "collection.changed");
}

#[test]
fn a_patch_merges_and_the_same_value_changes_nothing() {
    let mut line = Line::new();
    line.op(
        "label",
        "l-1",
        json!({ "op": "put", "value": { "name": "bug", "color": "red" } }),
    );
    let ack = line.op(
        "label",
        "l-1",
        json!({ "op": "patch", "fields": { "color": "blue" } }),
    );
    assert_eq!(ack, applied(2));
    assert_eq!(
        line.value("label", "l-1"),
        json!({ "name": "bug", "color": "blue" })
    );
    let item = &line.log.state().collections["label"]["l-1"];
    assert_eq!((item.created_ms, item.updated_ms), (1_001, 1_002));
    // Patching it to what it already holds is applied without a new seq.
    let again = line.op(
        "label",
        "l-1",
        json!({ "op": "patch", "fields": { "color": "blue" } }),
    );
    assert_eq!(again, applied(2));
    assert_eq!(line.events.len(), 2);
}

#[test]
fn a_removed_item_stays_as_a_tombstone_and_refuses_late_writes() {
    let mut line = Line::new();
    line.op("cycle", "c-1", json!({ "op": "put", "value": { "number": 1, "start": "2026-12-07", "end": "2026-12-20" } }));
    assert_eq!(
        line.op("cycle", "c-1", json!({ "op": "remove" })),
        applied(2)
    );
    let item = &line.log.state().collections["cycle"]["c-1"];
    assert!(item.removed);
    assert!(matches!(
        line.events.last(),
        Some(HomeEvent::Collection { item, .. }) if item.removed
    ));
    let late = line.op("cycle", "c-1", json!({ "op": "put", "value": { "number": 1, "start": "2026-12-07", "end": "2026-12-20" } }));
    assert_eq!(why(&late), Why::NotFound);
}

#[test]
fn what_the_kind_refuses_is_refused_and_changes_nothing() {
    let mut line = Line::new();
    for (op, expected) in [
        (json!({ "op": "patch", "fields": {} }), Why::NotFound),
        (json!({ "op": "remove" }), Why::NotFound),
        (
            json!({ "op": "put", "value": "not an object" }),
            Why::Invalid,
        ),
        (json!({ "op": "explode" }), Why::Invalid),
    ] {
        assert_eq!(why(&line.op("view", "v-1", op.clone())), expected, "{op}");
    }
    assert_eq!(line.events, Vec::new());
    assert!(line.log.state().collections.is_empty());
}

#[test]
fn an_unknown_kind_is_refused_by_name() {
    let mut line = Line::new();
    let ack = line.op("spaceship", "s-1", json!({ "op": "put", "value": {} }));
    assert!(
        matches!(ack, Ack::Refused(Refusal::UnknownCollection { ref kind }) if kind == "spaceship")
    );
}

#[test]
fn an_empty_id_is_refused() {
    let mut line = Line::new();
    let ack = line.op("label", " ", json!({ "op": "put", "value": {} }));
    assert_eq!(why(&ack), Why::Invalid);
}

#[test]
fn a_collection_command_needs_the_rules_that_read_it() {
    let command = Command::Collection {
        kind: "label".into(),
        id: "l-1".into(),
        op: json!({ "op": "remove" }),
    };
    assert_eq!(command.rules(), COLLECTION_RULES);
    const { assert!(<HomeRules as sequence::Rules>::VERSION >= COLLECTION_RULES) };
    let lead = Command::AsLead {
        core: "m-a".into(),
        command: Box::new(command),
    };
    assert_eq!(lead.rules(), COLLECTION_RULES);
}

#[test]
fn an_old_board_reads_as_having_no_collections() {
    let board: home::Board = serde_json::from_value(json!({ "tasks": {}, "claims": {} })).unwrap();
    assert!(board.collections.is_empty());
}

#[test]
fn the_new_task_fields_are_known_once() {
    let fields: Fields = serde_json::from_value(json!({
        "number": 123,
        "subscribers": ["human:alice"],
        "reminders": [{ "at": "2026-12-07T09:00:00Z" }],
        "sla": { "breachAt": null },
        "links": [{ "url": "https://example.com", "title": "x" }]
    }))
    .unwrap();
    validate(&fields, &StatusModel::default()).unwrap();
    let names: Vec<&str> = home::model::field_names().collect();
    for name in ["number", "subscribers", "reminders", "sla", "links"] {
        assert_eq!(names.iter().filter(|n| **n == name).count(), 1, "{name}");
    }
    let bad: Fields = serde_json::from_value(json!({ "subscribers": "alice" })).unwrap();
    assert_eq!(
        validate(&bad, &StatusModel::default()).unwrap_err().field,
        "subscribers"
    );
}
