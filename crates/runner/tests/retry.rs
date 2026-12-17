//! `run.retry`: which failed runs are tried again, and what their agent is
//! told when they are.

use runner::limit::{Failure, FailureKind};
use runner::model::{Run, Usages};
use runner::retry::{prompt, refusal};
use serde_json::json;

fn run(state: &str, session: Option<&str>, failure: Option<FailureKind>) -> Run {
    let mut run: Run = serde_json::from_value(json!({
        "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "state": state, "phase": null, "round": 0, "session": null,
        "agentSession": session, "costUsd": 0.0, "turns": 0, "tokens": 0,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": "boom",
        "approvedTools": [], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": null,
        "createdAtMs": 0, "updatedAtMs": 0
    }))
    .unwrap();
    run.failure = failure.map(|kind| Failure {
        kind,
        resets_at_ms: None,
        retry_at_ms: None,
    });
    run
}

#[test]
fn a_run_out_of_usage_or_with_a_session_to_resume_is_tried_again() {
    let usage = run("failed", None, Some(FailureKind::UsageLimit));
    assert_eq!(refusal(&usage, true), None);
    let resumable = run("failed", Some("s-1"), Some(FailureKind::Agent));
    assert_eq!(refusal(&resumable, true), None);
    let fresh = run("failed", None, Some(FailureKind::Agent));
    let why = refusal(&fresh, true).unwrap();
    assert!(
        why.contains("no session") || why.contains("before its agent had a session"),
        "{why}"
    );
    let gone = refusal(&usage, false).unwrap();
    assert!(gone.contains("worktree is gone"), "{gone}");
}

#[test]
fn a_stopped_or_landed_run_is_never_tried_again() {
    for state in ["stopped", "landed", "working", "ready"] {
        let r = run(state, Some("s-1"), Some(FailureKind::UsageLimit));
        let why = refusal(&r, true).unwrap();
        assert!(
            why.contains(&format!("r-1 is {state}: only a failed or interrupted run")),
            "{why}"
        );
    }
}

#[test]
fn the_agent_is_told_to_go_on_where_it_left_off() {
    let usage = prompt(&run("failed", None, Some(FailureKind::UsageLimit)));
    assert!(usage.contains("ran out of usage"), "{usage}");
    assert!(usage.contains("Continue where you left off"), "{usage}");
    let other = prompt(&run("failed", Some("s"), Some(FailureKind::Agent)));
    assert!(other.contains("Your last turn failed: boom"), "{other}");
}

#[test]
fn an_interrupted_run_is_resumed_with_or_without_a_session() {
    for session in [Some("s-1"), None] {
        let r = run("interrupted", session, None);
        assert_eq!(refusal(&r, true), None, "{session:?}");
    }
    let gone = refusal(&run("interrupted", Some("s-1"), None), false).unwrap();
    assert!(gone.contains("worktree is gone"), "{gone}");
    let told = prompt(&run("interrupted", Some("s-1"), None));
    assert!(
        told.contains("Dispatch restarted while you worked"),
        "{told}"
    );
    assert!(told.contains("Continue where you left off"), "{told}");
}
