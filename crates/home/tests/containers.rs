//! Lane G of the Linear parity plan: a container's own fields (G1, G3) and
//! updates with health (G2), over a real line.

use home::collection::Why;
use home::containers::{self, CONTAINER, Health, UPDATE};
use home::{Ack, Command, HomeRules, Refusal};
use sequence::Sequencer;
use serde_json::{Value, json};

const DAY: i64 = 24 * 60 * 60 * 1000;

struct Line {
    log: Sequencer<HomeRules>,
    n: i64,
    at_ms: i64,
}

impl Line {
    fn new() -> Line {
        let mut line = Line {
            log: Sequencer::in_memory().unwrap(),
            n: 0,
            at_ms: 1_000,
        };
        for (id, kind) in [
            ("e-000001", "project"),
            ("e-000002", "initiative"),
            ("e-000003", "milestone"),
            ("t-000001", "task"),
        ] {
            let ack = line.send(
                "human:alice",
                &json!({ "type": "create", "id": id, "fields": { "title": id, "kind": kind } }),
            );
            assert!(matches!(ack, Ack::Applied { .. }), "{ack:?}");
        }
        line
    }

    fn send(&mut self, actor: &str, command: &Value) -> Ack {
        self.n += 1;
        self.at_ms += 1;
        let command: Command = serde_json::from_value(command.clone()).unwrap();
        self.log
            .submit(&format!("c{}", self.n), actor, self.at_ms, &command)
            .unwrap()
            .ack
    }

    fn op(&mut self, actor: &str, kind: &str, id: &str, op: Value) -> Result<(), Why> {
        let mut command = json!({ "type": "collection", "kind": kind, "id": id });
        command["op"] = op;
        match self.send(actor, &command) {
            Ack::Applied { .. } => Ok(()),
            Ack::Refused(Refusal::Collection { cause, .. }) => Err(cause),
            other => panic!("{other:?}"),
        }
    }

    fn post(&mut self, actor: &str, id: &str, container: &str, health: &str) -> Result<(), Why> {
        self.op(
            actor,
            UPDATE,
            id,
            json!({ "op": "post", "container": container, "health": health, "body": "so far" }),
        )
    }
}

// G1, test first: a project status outside the project vocabulary is
// refused.
#[test]
fn a_project_status_outside_its_vocabulary_is_refused() {
    let mut line = Line::new();
    let put = |status: &str| json!({ "op": "put", "value": { "status": status } });
    assert_eq!(
        line.op("human:alice", CONTAINER, "e-000001", put("paused")),
        Ok(())
    );
    assert_eq!(
        line.op("human:alice", CONTAINER, "e-000001", put("in progress")),
        Err(Why::Invalid)
    );
    // An initiative has its own words (G3).
    assert_eq!(
        line.op("human:alice", CONTAINER, "e-000002", put("paused")),
        Err(Why::Invalid)
    );
    assert_eq!(
        line.op("human:alice", CONTAINER, "e-000002", put("proposed")),
        Ok(())
    );
    // Only projects and initiatives have these fields.
    assert_eq!(
        line.op("human:alice", CONTAINER, "e-000003", put("planned")),
        Err(Why::Invalid)
    );
    assert_eq!(
        line.op("human:alice", CONTAINER, "t-404404", put("planned")),
        Err(Why::NotFound)
    );
    assert_eq!(
        line.op(
            "human:alice",
            CONTAINER,
            "e-000001",
            json!({ "op": "patch", "fields": { "lead": "@bob", "members": ["@bob", "@carol"] } })
        ),
        Ok(())
    );
    let c = containers::container(line.log.state(), "e-000001");
    assert_eq!(c.status.as_deref(), Some("paused"));
    assert_eq!(c.lead.as_deref(), Some("@bob"));
    assert_eq!(c.members, vec!["@bob", "@carol"]);
}

// G2, test first: health on the container follows the latest update; a
// missing update is flagged after the schedule.
#[test]
fn health_follows_the_latest_update_and_a_missing_one_is_flagged() {
    let mut line = Line::new();
    assert_eq!(containers::health(line.log.state(), "e-000001"), None);
    line.post("human:bob", "u-1", "e-000001", "onTrack")
        .unwrap();
    line.post("human:bob", "u-2", "e-000001", "atRisk").unwrap();
    assert_eq!(
        containers::health(line.log.state(), "e-000001"),
        Some(Health::AtRisk)
    );
    // Updates go on containers only.
    assert_eq!(
        line.post("human:bob", "u-3", "t-000001", "onTrack"),
        Err(Why::Invalid)
    );

    // No schedule, never late.
    assert_eq!(
        containers::late(line.log.state(), "e-000001", 100 * DAY),
        None
    );
    line.op(
        "human:alice",
        CONTAINER,
        "e-000001",
        json!({ "op": "put", "value": { "lead": "@bob", "updateEveryDays": 7 } }),
    )
    .unwrap();
    let last = line.log.state().collections[UPDATE]["u-2"].created_ms;
    assert_eq!(
        containers::late(line.log.state(), "e-000001", last + 7 * DAY),
        None
    );
    let late = containers::late(line.log.state(), "e-000001", last + 7 * DAY + 1).unwrap();
    assert_eq!(late.due_ms, last + 7 * DAY);
    assert_eq!(late.lead.as_deref(), Some("@bob"));
}

#[test]
fn only_who_posted_an_update_edits_or_deletes_it() {
    let mut line = Line::new();
    line.post("human:bob", "u-1", "e-000001", "onTrack")
        .unwrap();
    let edit = json!({ "op": "edit", "health": "offTrack" });
    assert_eq!(
        line.op("human:carol", UPDATE, "u-1", edit.clone()),
        Err(Why::Invalid)
    );
    assert_eq!(line.op("human:bob", UPDATE, "u-1", edit), Ok(()));
    assert_eq!(
        containers::health(line.log.state(), "e-000001"),
        Some(Health::OffTrack)
    );
    assert_eq!(
        line.op("human:carol", UPDATE, "u-1", json!({ "op": "delete" })),
        Err(Why::Invalid)
    );
    assert_eq!(
        line.op("human:bob", UPDATE, "u-1", json!({ "op": "delete" })),
        Ok(())
    );
    assert_eq!(containers::health(line.log.state(), "e-000001"), None);
    assert_eq!(
        line.post("human:bob", "u-1", "e-000001", "onTrack"),
        Err(Why::NotFound)
    );
}
