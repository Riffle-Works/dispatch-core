//! What the line carries besides tasks: team docs (and, later, team memory
//! and the sync role) are decided by the same log, so replaying it gives
//! the same state.

use docs::ops::DocOp;
use docs::{NewDoc, NewLink, Op, Rel, Scope};
use home::{Ack, Command, HomeRules};
use sequence::Sequencer;
use serde_json::json;

const ALICE: &str = "human:alice";

fn send(log: &mut Sequencer<HomeRules>, n: &mut i64, actor: &str, command: &Command) -> Ack {
    *n += 1;
    log.submit(&format!("c{n}"), actor, 1_000 * *n, command)
        .unwrap()
        .ack
}

#[test]
fn team_docs_replay_to_the_same_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.db");
    let mut log = Sequencer::<HomeRules>::open(&path).unwrap();
    let mut n = 0;
    let fields = serde_json::from_value(json!({ "title": "T", "status": "ready" })).unwrap();
    send(
        &mut log,
        &mut n,
        ALICE,
        &Command::Create {
            id: "t-1".into(),
            fields,
        },
    );
    let create = Command::Doc {
        op: Op::Create(NewDoc {
            slug: None,
            title: "Plan".into(),
            body: "# Plan\n## Steps\none\n".into(),
            scope: Scope::Team,
            links: vec![NewLink {
                target: "task:t-1".into(),
                rel: Rel::Plan,
            }],
            origin: None,
            parent: None,
        }),
    };
    let Ack::Doc(docs::Ack::Done { doc, .. }) = send(&mut log, &mut n, "run:r-1", &create) else {
        panic!("not created")
    };
    let edit = Command::Doc {
        op: Op::Edit {
            doc: doc.clone(),
            ops: vec![DocOp::Append {
                text: "two".into(),
                section: Some("Steps".into()),
            }],
            base: Some(1),
        },
    };
    send(&mut log, &mut n, ALICE, &edit);
    let unknown = Command::Doc {
        op: Op::Link {
            doc: doc.clone(),
            target: "task:t-404".into(),
            rel: Rel::Context,
            remove: false,
            replace: false,
        },
    };
    assert!(matches!(
        send(&mut log, &mut n, ALICE, &unknown),
        Ack::Doc(docs::Ack::Refused(docs::Refusal::NotFound { .. }))
    ));
    assert_eq!(
        log.state().docs.docs[&doc].head().body,
        "# Plan\n## Steps\none\ntwo\n"
    );
    log.check_replay().unwrap();
    let state = log.state().clone();
    drop(log);
    let log = Sequencer::<HomeRules>::open(&path).unwrap();
    assert_eq!(log.state(), &state);
}

#[test]
fn team_memory_replays_to_the_same_state() {
    let mut log = Sequencer::<HomeRules>::in_memory().unwrap();
    let mut n = 0;
    let save = Command::Memory {
        op: memory::Op::Save(memory::NewEntry {
            scope: memory::Scope::Team,
            kind: memory::Kind::Hazard,
            title: "pnpm ignores onlyBuilt".into(),
            body: String::new(),
            milestone: None,
            applies_to: vec![],
            project: None,
            pinned: false,
            supersedes: None,
            origin: None,
        }),
    };
    let Ack::Memory(memory::Ack::Done {
        proposal: Some(p), ..
    }) = send(&mut log, &mut n, "run:r-1", &save)
    else {
        panic!("not proposed")
    };
    let decide = Command::Memory {
        op: memory::Op::Decide {
            proposal: p,
            approve: true,
            reason: None,
        },
    };
    send(&mut log, &mut n, ALICE, &decide);
    assert_eq!(log.state().memory.entries.len(), 1);
    log.check_replay().unwrap();
}

#[test]
fn two_cores_never_both_sync_one_board() {
    let mut log = Sequencer::<HomeRules>::in_memory().unwrap();
    let mut n = 0;
    let take = |core: &str, previous: Option<&str>| Command::Syncer {
        core: Some(core.into()),
        previous: previous.map(str::to_owned),
    };
    let first = send(&mut log, &mut n, ALICE, &take("core-a", None));
    let second = send(&mut log, &mut n, "human:bob", &take("core-b", None));
    assert!(matches!(first, Ack::Applied { .. }));
    let Ack::Refused(home::Refusal::SyncHeld { syncer: Some(held) }) = second else {
        panic!("{second:?}")
    };
    assert_eq!(held.core, "core-a");
    assert_eq!(log.state().syncer.as_ref().unwrap().core, "core-a");
    let handover = send(
        &mut log,
        &mut n,
        "human:bob",
        &take("core-b", Some("core-a")),
    );
    assert!(matches!(handover, Ack::Applied { .. }));
    let stale = send(&mut log, &mut n, ALICE, &take("core-a", None));
    assert!(
        matches!(stale, Ack::Refused(_)),
        "a stale handover is refused"
    );
    assert_eq!(log.state().syncer.as_ref().unwrap().core, "core-b");
    log.check_replay().unwrap();
}
