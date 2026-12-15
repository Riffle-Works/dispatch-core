//! Runs on other machines: marked with their machine, and kept as last seen
//! while the machine is out of reach, never shown as failed.

use runner::elsewhere::{Reached, Seen, merge};
use runner::model::{Run, RunState, Usages};
use serde_json::json;

fn run(id: &str, state: &str) -> Run {
    serde_json::from_value(json!({
        "id": id, "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "state": state, "phase": null, "round": 0, "session": null,
        "agentSession": null, "costUsd": 0.0, "turns": 0, "tokens": 0,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
        "approvedTools": [], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": null, "createdAtMs": 0, "updatedAtMs": 0
    }))
    .unwrap()
}

#[test]
fn a_reachable_machines_runs_carry_its_name() {
    let mut seen = Seen::new();
    let (runs, why) = merge(
        "cloud",
        Reached::Runs(vec![run("r-1", "working")]),
        &mut seen,
    );
    assert_eq!(why, None);
    assert_eq!(runs[0].machine.as_deref(), Some("cloud"));
    assert_eq!(runs[0].unreachable_since_ms, None);
}

#[test]
fn an_unreachable_machine_shows_its_runs_as_last_seen_not_failed() {
    let mut seen = Seen::new();
    merge(
        "cloud",
        Reached::Runs(vec![run("r-1", "working")]),
        &mut seen,
    );
    let lost = Reached::Unreachable {
        error: "ssh: connect timed out".into(),
        since_ms: 42,
    };
    let (runs, why) = merge("cloud", lost, &mut seen);
    assert_eq!(runs.len(), 1);
    assert_eq!(
        runs[0].state,
        RunState::Working,
        "last observed, not failed"
    );
    assert_eq!(runs[0].unreachable_since_ms, Some(42));
    assert_eq!(runs[0].machine.as_deref(), Some("cloud"));
    let why = why.unwrap();
    assert_eq!((why.machine.as_str(), why.since_ms), ("cloud", 42));
    assert!(why.error.contains("timed out"));
}

#[test]
fn back_in_reach_the_runs_are_fresh_again() {
    let mut seen = Seen::new();
    merge(
        "cloud",
        Reached::Runs(vec![run("r-1", "working")]),
        &mut seen,
    );
    let lost = Reached::Unreachable {
        error: "down".into(),
        since_ms: 1,
    };
    merge("cloud", lost, &mut seen);
    let (runs, why) = merge("cloud", Reached::Runs(vec![run("r-1", "ready")]), &mut seen);
    assert_eq!(why, None);
    assert_eq!(runs[0].unreachable_since_ms, None);
    assert_eq!(runs[0].state, RunState::Ready);
}

#[test]
fn a_machine_never_seen_and_out_of_reach_has_no_runs_but_is_named() {
    let mut seen = Seen::new();
    let lost = Reached::Unreachable {
        error: "down".into(),
        since_ms: 1,
    };
    let (runs, why) = merge("box", lost, &mut seen);
    assert_eq!(runs, Vec::<Run>::new());
    assert_eq!(why.unwrap().machine, "box");
}
