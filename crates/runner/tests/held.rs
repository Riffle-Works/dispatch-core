//! A run whose agent waits mid-turn on its person says so in `waitingOn`.

use kernel::events::Event;
use runner::held::{Held, apply, change};
use runner::model::{Phase, Run};
use runner::outcome::run_settled;
use serde_json::{Value, json};

fn run() -> Run {
    serde_json::from_value(json!({
        "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "worktree": { "path": "/w", "branch": "b", "base": "main",
                                        "baseSha": "0" },
        "state": "working", "phase": "work", "round": 0, "session": "s1",
        "agentSession": null, "costUsd": 0.0, "turns": 0, "tokens": 0, "caps": {},
        "writes": [], "reason": null, "approvedTools": [], "landed": null,
        "pending": null, "usage": { "work": { "costUsd": 0.0, "turns": 0, "tokens": 0 },
            "reviews": { "costUsd": 0.0, "turns": 0, "tokens": 0 },
            "review": { "costUsd": 0.0, "turns": 0, "tokens": 0 } },
        "model": null, "createdAtMs": 0, "updatedAtMs": 0
    }))
    .unwrap()
}

fn sent(message: &Value) -> Event {
    Event {
        seq: 1,
        kind: "message.sent".into(),
        at_ms: 0,
        data: json!({ "message": message, "deliveries": [] })
            .as_object()
            .cloned()
            .unwrap(),
    }
}

fn question(id: &str, to: &str, blocking: bool) -> Event {
    sent(&json!({
        "id": id, "kind": "question", "from": "agent:me/s1", "to": [to],
        "blocking": blocking, "body": "Write /etc/hosts?",
        "data": { "type": "scope", "paths": ["/etc/hosts"] }
    }))
}

#[test]
fn a_blocking_question_to_a_person_holds_the_run_until_answered() {
    let asked = change(&question("m-1", "human:me", true)).unwrap();
    assert_eq!(
        asked,
        Held::Asked {
            session: "s1".into(),
            question: "m-1".into()
        }
    );
    let mut r = run();
    assert!(!run_settled(&r), "a working run is not settled");
    assert!(apply(&mut r, &asked));
    assert!(!apply(&mut r, &asked), "the same question is held once");
    assert_eq!(r.waiting_on, ["m-1"]);
    assert!(run_settled(&r), "`run start --wait` returns on it");
    assert_eq!(
        serde_json::to_value(&r).unwrap()["waitingOn"],
        json!(["m-1"])
    );

    let answer = change(&sent(&json!({
        "id": "m-2", "kind": "answer", "from": "human:me", "to": ["agent:me/s1"],
        "replyTo": "m-1", "blocking": false, "body": "no"
    })))
    .unwrap();
    assert!(apply(&mut r, &answer));
    assert!(r.waiting_on.is_empty() && !run_settled(&r));
}

#[test]
fn only_a_blocking_question_to_a_person_from_the_live_session_holds() {
    assert_eq!(change(&question("m-1", "human:me", false)), None);
    assert_eq!(change(&question("m-1", "agent:me/s2", true)), None);
    let mut other = sent(
        &json!({ "id": "m-1", "kind": "message", "from": "agent:me/s1",
                                 "to": ["human:me"], "blocking": true }),
    );
    assert_eq!(change(&other), None);
    other.kind = "message.read".into();
    assert_eq!(change(&other), None);

    let asked = change(&question("m-1", "human:me", true)).unwrap();
    let mut gone = run();
    gone.session = Some("s0".into());
    assert!(!apply(&mut gone, &asked), "an earlier session's question");
    let mut between = run();
    between.phase = None;
    assert!(!apply(&mut between, &asked), "no agent session runs");
    let mut review = run();
    review.phase = Some(Phase::Review);
    assert!(apply(&mut review, &asked));
}
