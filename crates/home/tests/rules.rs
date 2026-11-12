//! The task and claim cases of `packages/hub/test/hub.test.ts`, ported. The
//! session cases (beats, stalls) belong to phase 3.

use std::collections::BTreeMap;

use home::model::Fields;
use home::rules::ReleaseReason;
use home::{Ack, ClaimOverlap, Command, HomeEvent, HomeRules, Refusal};
use sequence::{Sequencer, Submitted};
use serde_json::{Value, json};

const START: i64 = 1_794_416_400_000;
const ALICE: &str = "human:alice";
const BOB: &str = "human:bob";

struct Board {
    log: Sequencer<HomeRules>,
    events: Vec<HomeEvent>,
    n: u32,
}

impl Board {
    fn new() -> Board {
        Board {
            log: Sequencer::in_memory().unwrap(),
            events: Vec::new(),
            n: 0,
        }
    }

    fn send(&mut self, actor: &str, command: &Command) -> Ack {
        self.n += 1;
        let cid = format!("c{}", self.n);
        self.send_as(&cid, actor, command).ack
    }

    fn send_as(&mut self, cid: &str, actor: &str, command: &Command) -> Submitted<Ack, HomeEvent> {
        let out = self
            .log
            .submit(cid, actor, START + i64::from(self.n), command)
            .unwrap();
        self.events.extend(out.events.clone());
        out
    }

    fn create(&mut self, id: &str, fields: Value) -> Ack {
        self.send(
            ALICE,
            &Command::Create {
                id: id.into(),
                fields: f(fields),
            },
        )
    }

    fn set(&mut self, actor: &str, id: &str, fields: Value, base: &[(&str, u64)]) -> Ack {
        let base = base.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
        self.send(
            actor,
            &Command::Set {
                id: id.into(),
                fields: f(fields),
                base,
            },
        )
    }

    fn claim(&mut self, task: &str, holder: &str, writes: &[&str]) -> Ack {
        let writes = writes.iter().map(|w| (*w).to_owned()).collect();
        self.send(
            ALICE,
            &Command::Claim {
                task: task.into(),
                holder: holder.into(),
                writes,
            },
        )
    }

    fn field(&self, id: &str, name: &str) -> Value {
        self.log.state().tasks[id].fields[name].value.clone()
    }
}

fn f(v: Value) -> Fields {
    serde_json::from_value(v).unwrap()
}

fn applied(seq: u64) -> Ack {
    Ack::Applied {
        seq,
        renamed: None,
        stale: BTreeMap::new(),
    }
}

#[test]
fn a_create_is_ordered_stored_and_announced() {
    let mut b = Board::new();
    assert_eq!(
        b.create("t-1", json!({ "title": "Claims", "status": "ready" })),
        applied(1)
    );
    assert!(
        matches!(&b.events[..], [HomeEvent::Created { id, rev: 1, actor, .. }] if id == "t-1" && actor == ALICE)
    );
    let status = &b.log.state().tasks["t-1"].fields["status"];
    assert_eq!(
        (status.value.clone(), status.rev, status.actor.as_str()),
        (json!("ready"), 1, ALICE)
    );
    assert_eq!(b.field("t-1", "created"), json!("2026-11-11T17:00:00.001Z"));
}

#[test]
fn a_resent_command_is_applied_once_and_answered_the_same() {
    let mut b = Board::new();
    let command = Command::Create {
        id: "t-1".into(),
        fields: Fields::new(),
    };
    let first = b.send_as("same", ALICE, &command);
    let again = b.send_as("same", ALICE, &command);
    assert_eq!(again.ack, first.ack);
    assert!(again.duplicate);
    assert_eq!(b.events.len(), 1);
    assert_eq!(b.log.state().tasks.len(), 1);
}

#[test]
fn a_taken_id_is_renamed_not_refused() {
    let mut b = Board::new();
    b.create("t-1", json!({}));
    let Ack::Applied {
        renamed: Some(fresh),
        ..
    } = b.send(
        BOB,
        &Command::Create {
            id: "t-1".into(),
            fields: f(json!({ "title": "Bob's" })),
        },
    )
    else {
        panic!("expected a rename");
    };
    assert!(fresh.starts_with("t-") && fresh != "t-1");
    assert_eq!(b.field(&fresh, "title"), json!("Bob's"));
}

#[test]
fn an_offline_edit_loses_to_a_later_one_and_is_told_what_won() {
    let mut b = Board::new();
    b.create("t-9", json!({ "status": "ready", "title": "Old" }));
    b.set(BOB, "t-9", json!({ "status": "landed" }), &[("status", 1)]);
    let ack = b.set(
        ALICE,
        "t-9",
        json!({ "status": "review" }),
        &[("status", 1)],
    );
    let Ack::Refused(Refusal::Stale { stale }) = ack else {
        panic!("{ack:?}")
    };
    assert_eq!(stale["status"].value, json!("landed"));
    assert_eq!(
        (stale["status"].rev, stale["status"].actor.as_str()),
        (2, BOB)
    );
    assert_eq!(b.field("t-9", "status"), json!("landed"));
}

#[test]
fn a_set_applies_its_fresh_fields_and_reports_its_stale_ones() {
    let mut b = Board::new();
    b.create("t-9", json!({ "status": "ready", "title": "Old" }));
    b.set(BOB, "t-9", json!({ "status": "landed" }), &[]);
    let ack = b.set(
        ALICE,
        "t-9",
        json!({ "status": "review", "title": "New" }),
        &[("status", 1), ("title", 1)],
    );
    let Ack::Applied { seq: 3, stale, .. } = ack else {
        panic!("{ack:?}")
    };
    assert_eq!(stale["status"].value, json!("landed"));
    let Some(HomeEvent::Changed { fields, .. }) = b.events.last() else {
        panic!()
    };
    assert_eq!(fields["title"], json!("New"));
    assert!(!fields.contains_key("status"));
}

#[test]
fn setting_a_field_to_the_value_it_holds_raises_no_event() {
    let mut b = Board::new();
    b.create("t-1", json!({ "status": "ready" }));
    assert_eq!(
        b.set(BOB, "t-1", json!({ "status": "ready" }), &[]),
        applied(1)
    );
    assert_eq!(b.events.len(), 1);
}

#[test]
fn appends_are_always_accepted_and_kept_in_order() {
    let mut b = Board::new();
    b.create("t-1", json!({}));
    for (who, text) in [(ALICE, "first"), (BOB, "second")] {
        b.send(
            who,
            &Command::Append {
                id: "t-1".into(),
                kind: "comment".into(),
                entry: json!(text),
            },
        );
    }
    let records = &b.log.state().tasks["t-1"].records;
    let got: Vec<(u64, &str, &Value)> = records
        .iter()
        .map(|r| (r.seq, r.actor.as_str(), &r.entry))
        .collect();
    assert_eq!(
        got,
        [(2, ALICE, &json!("first")), (3, BOB, &json!("second"))]
    );
}

#[test]
fn a_removed_task_refuses_later_writes_and_frees_its_id_for_nobody() {
    let mut b = Board::new();
    b.create("t-1", json!({}));
    b.send(ALICE, &Command::Remove { id: "t-1".into() });
    let late = b.set(BOB, "t-1", json!({ "status": "landed" }), &[]);
    assert_eq!(
        late,
        Ack::Refused(Refusal::UnknownTask { id: "t-1".into() })
    );
    assert!(matches!(
        b.create("t-1", json!({})),
        Ack::Applied {
            renamed: Some(_),
            ..
        }
    ));
}

fn claims_board() -> Board {
    let mut b = Board::new();
    for id in ["t-12", "t-15", "t-20"] {
        b.create(id, json!({}));
    }
    b
}

#[test]
fn the_first_claim_wins_and_the_second_is_told_who_holds_it() {
    let mut b = claims_board();
    assert!(matches!(
        b.claim("t-12", "a1", &["src/team/**"]),
        Ack::Applied { .. }
    ));
    let Ack::Refused(Refusal::Held { holder }) = b.claim("t-12", "b1", &["docs/**"]) else {
        panic!()
    };
    assert_eq!(holder.holder, "a1");
}

#[test]
fn a_claim_whose_paths_overlap_another_task_is_granted_and_names_the_overlap() {
    let mut b = claims_board();
    b.claim("t-12", "a1", &["src/team/**"]);
    let ack = b.claim("t-15", "b1", &["src/team/routes.ts", "docs/a.md"]);
    assert!(matches!(ack, Ack::Applied { .. }), "{ack:?}");
    let Some(HomeEvent::ClaimGranted { claim, overlaps }) = b.events.last() else {
        panic!("{:?}", b.events.last())
    };
    assert_eq!(claim.task, "t-15");
    assert_eq!(
        overlaps,
        &vec![ClaimOverlap {
            task: "t-12".into(),
            holder: "a1".into(),
            paths: vec!["src/team/routes.ts".into()],
        }]
    );
    assert!(matches!(
        b.claim("t-20", "b1", &["docs/**"]),
        Ack::Applied { .. }
    ));
    let Some(HomeEvent::ClaimGranted { overlaps, .. }) = b.events.last() else {
        panic!()
    };
    assert_eq!(overlaps[0].task, "t-15", "docs/a.md overlaps docs/**");
    assert!(
        b.log.check_replay().is_ok(),
        "replay reaches the same board"
    );
}

#[test]
fn a_claim_with_no_paths_holds_only_its_task() {
    let mut b = claims_board();
    b.claim("t-12", "a1", &[]);
    assert!(matches!(
        b.claim("t-15", "b1", &["src/**"]),
        Ack::Applied { .. }
    ));
}

#[test]
fn the_holder_can_widen_its_claim_and_only_the_holder_can_release_it() {
    let mut b = claims_board();
    b.claim("t-12", "a1", &["src/a.ts"]);
    assert!(matches!(
        b.claim("t-12", "a1", &["src/a.ts", "src/b.ts"]),
        Ack::Applied { .. }
    ));
    assert_eq!(
        b.log.state().claims["t-12"].writes,
        ["src/a.ts", "src/b.ts"]
    );
    let release = |b: &mut Board, holder: &str| {
        b.send(
            BOB,
            &Command::Release {
                task: "t-12".into(),
                holder: holder.into(),
            },
        )
    };
    assert_eq!(release(&mut b, "b1"), Ack::Refused(Refusal::NotHolder));
    assert!(matches!(release(&mut b, "a1"), Ack::Applied { .. }));
    assert!(matches!(b.claim("t-12", "b1", &[]), Ack::Applied { .. }));
}

#[test]
fn removing_a_claimed_task_releases_its_claim() {
    let mut b = claims_board();
    b.claim("t-12", "a1", &[]);
    b.send(ALICE, &Command::Remove { id: "t-12".into() });
    assert!(b.log.state().claims.is_empty());
    assert!(matches!(
        b.events.last(),
        Some(HomeEvent::ClaimReleased {
            reason: ReleaseReason::Removed,
            ..
        })
    ));
}

#[test]
fn records_of_an_unknown_kind_are_refused() {
    let mut b = Board::new();
    b.create("t-1", json!({}));
    let ack = b.send(
        ALICE,
        &Command::Append {
            id: "t-1".into(),
            kind: "gossip".into(),
            entry: json!("x"),
        },
    );
    assert_eq!(
        ack,
        Ack::Refused(Refusal::UnknownRecordKind {
            kind: "gossip".into()
        })
    );
}

#[test]
fn replaying_any_recorded_log_reproduces_the_stored_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.db");
    let mut log = Sequencer::<HomeRules>::open(&path).unwrap();
    let mut send = |n: usize, actor: &str, command: Command| {
        let at = START + i64::try_from(n).unwrap();
        log.submit(&format!("c{n}"), actor, at, &command).unwrap();
    };
    // A busy log: creates with collisions, sets with and without bases,
    // appends, claims, overlaps, releases and removes, past two checkpoints.
    for n in 0..450 {
        let id = format!("t-{}", n % 37);
        let command = match n % 9 {
            0 | 1 => Command::Create {
                id,
                fields: f(json!({ "title": format!("task {n}"), "status": "ready" })),
            },
            2 => Command::Set {
                id,
                fields: f(json!({ "status": "working" })),
                base: BTreeMap::new(),
            },
            3 => Command::Set {
                id,
                fields: f(json!({ "title": format!("t{n}") })),
                base: [("title".to_owned(), 1)].into(),
            },
            4 => Command::Append {
                id,
                kind: "comment".into(),
                entry: json!(n),
            },
            5 => Command::Claim {
                task: id,
                holder: format!("s{}", n % 3),
                writes: vec![format!("src/{}/**", n % 4)],
            },
            6 => Command::Release {
                task: id,
                holder: format!("s{}", n % 3),
            },
            7 => Command::Remove { id },
            _ => Command::Append {
                id,
                kind: "finding".into(),
                entry: json!({ "n": n }),
            },
        };
        send(n, if n % 2 == 0 { ALICE } else { BOB }, command);
    }
    log.check_replay().unwrap();
    let state = log.state().clone();
    drop(log);
    let reopened = Sequencer::<HomeRules>::open(&path).unwrap();
    assert_eq!(reopened.state(), &state);
    reopened.check_replay().unwrap();
}

#[test]
fn a_clear_fact_keeps_its_place_in_the_line_and_changes_nothing() {
    let mut b = Board::new();
    b.create("t-1", json!({ "title": "A" }));
    let before = b.log.state().clone();
    let events = b.events.len();
    let out = b.send_as(
        "fact-1",
        "server",
        &Command::Clear {
            fact: json!({ "kind": "device.silent", "devices": ["k1"] }),
        },
    );
    assert!(matches!(out.ack, Ack::Applied { .. }), "{:?}", out.ack);
    assert_eq!(b.log.state(), &before);
    assert_eq!(b.events.len(), events, "no events");
    assert_eq!(b.log.last(), 2, "it holds its number");
    b.log.check_replay().unwrap();
}
