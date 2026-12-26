//! What of a host's report is worth saving and sending with its run.

use runner::model::{Action, Phase, Run, RunState};
use runner::news::{FRESH_MS, worth_sending};
use serde_json::json;

const AT: i64 = 1_000_000;

type Change = fn(&mut Run);

fn run() -> Run {
    serde_json::from_value(json!({
        "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "worktree": { "path": "/w", "branch": "b", "base": "main",
                                        "baseSha": "0" },
        "state": "working", "phase": "work", "round": 0, "session": "s1",
        "agentSession": null, "costUsd": 0.0, "turns": 0, "tokens": 0, "caps": {},
        "writes": ["a.rs"], "reason": null, "approvedTools": [], "landed": null,
        "pending": null, "usage": { "work": { "costUsd": 0.0, "turns": 0, "tokens": 0 },
            "reviews": { "costUsd": 0.0, "turns": 0, "tokens": 0 },
            "review": { "costUsd": 0.0, "turns": 0, "tokens": 0 } },
        "model": null, "createdAtMs": 0, "updatedAtMs": AT
    }))
    .unwrap()
}

#[test]
fn a_run_nothing_changed_on_waits_until_its_time_is_due() {
    let r = run();
    assert!(!worth_sending(&r, &r, AT));
    assert!(!worth_sending(&r, &r, AT + FRESH_MS - 1));
    assert!(worth_sending(&r, &r, AT + FRESH_MS));
}

#[test]
fn a_clock_set_back_does_not_leave_a_time_in_the_future() {
    let r = run();
    assert!(worth_sending(&r, &r, AT - 1));
}

#[test]
fn any_change_on_the_run_is_sent_at_once() {
    let changes: [(&str, Change); 13] = [
        ("state", |r| r.state = RunState::Starting),
        ("phase", |r| r.phase = Some(Phase::Fix)),
        ("session", |r| r.session = None),
        ("agent session", |r| r.agent_session = Some("a".into())),
        ("cost", |r| r.cost_usd = 0.01),
        ("turns", |r| r.turns = 1),
        ("tokens", |r| r.tokens = 1),
        ("one session's usage", |r| r.usage.review.tokens = 1),
        ("writes", |r| r.writes.push("b.rs".into())),
        ("reason", |r| r.reason = Some("why".into())),
        ("asked", |r| r.asked.push("m-1".into())),
        ("waiting on", |r| r.waiting_on.push("m-1".into())),
        ("pending", |r| r.pending = Some(Action::Check)),
    ];
    let before = run();
    for (what, change) in changes {
        let mut after = before.clone();
        change(&mut after);
        assert!(worth_sending(&before, &after, AT), "{what}");
    }
}
