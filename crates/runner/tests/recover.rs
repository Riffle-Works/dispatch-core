//! A core that starts again: what becomes of each run that was live. Its
//! host still running is followed again; one gone resumes its agent's
//! session; a step of the core's own runs again; a run that cannot go on
//! by itself is interrupted, never failed.

use runner::model::{Action, Adapter, Phase, Run, RunState, Usages};
use runner::recover::{Recovery, not_resumed, pinned_pid, recovery, runs};
use serde_json::json;
use terminals::store::State;

fn run(state: RunState, phase: Option<Phase>, session: Option<&str>) -> Run {
    let mut run: Run = serde_json::from_value(json!({
        "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "state": "working", "phase": null, "round": 0, "session": "t9",
        "agentSession": session, "costUsd": 0.0, "turns": 0, "tokens": 0,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
        "approvedTools": [], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": null,
        "createdAtMs": 0, "updatedAtMs": 0
    }))
    .unwrap();
    run.state = state;
    run.phase = phase;
    run
}

#[test]
fn a_run_whose_host_still_runs_is_left_to_it() {
    for t in [State::Live, State::Starting] {
        let r = run(RunState::Working, Some(Phase::Work), Some("s-1"));
        assert_eq!(recovery(&r, Some(t)), Recovery::Leave);
    }
}

#[test]
fn a_working_run_whose_host_is_gone_resumes_its_agents_session() {
    for (state, phase) in [
        (RunState::Working, Phase::Work),
        (RunState::Fixing, Phase::Fix),
        (RunState::Working, Phase::Answer),
        (RunState::Browsing, Phase::Browse),
    ] {
        let r = run(state, Some(phase), Some("s-1"));
        assert_eq!(recovery(&r, None), Recovery::Resume, "{state:?} {phase:?}");
        assert_eq!(
            recovery(&r, Some(State::Ended)),
            Recovery::Resume,
            "{state:?} {phase:?}"
        );
    }
}

#[test]
fn a_run_still_starting_starts_again() {
    let r = run(RunState::Starting, Some(Phase::Work), None);
    assert_eq!(
        recovery(&r, Some(State::Ended)),
        Recovery::Redo(RunState::Starting, Action::Launch)
    );
    let never = run(RunState::Starting, None, None);
    assert_eq!(
        recovery(&never, None),
        Recovery::Redo(RunState::Starting, Action::Launch),
        "the last core died before its terminal started"
    );
}

#[test]
fn a_run_that_was_checking_runs_its_checks_again() {
    for state in [RunState::Checking, RunState::Browsing, RunState::Reviewing] {
        let r = run(state, None, Some("s-1"));
        assert_eq!(
            recovery(&r, None),
            Recovery::Redo(RunState::Checking, Action::Check),
            "{state:?}"
        );
    }
}

#[test]
fn a_review_whose_host_is_gone_starts_again() {
    let r = run(RunState::Reviewing, Some(Phase::Review), Some("s-1"));
    assert_eq!(
        recovery(&r, None),
        Recovery::Redo(RunState::Reviewing, Action::Review)
    );
    let r = run(RunState::Reviewing, Some(Phase::Security), Some("s-1"));
    assert_eq!(
        recovery(&r, None),
        Recovery::Redo(RunState::Reviewing, Action::Security)
    );
}

#[test]
fn what_waits_on_a_person_rests_or_is_pending_is_left_alone() {
    for state in [
        RunState::Waiting,
        RunState::Ready,
        RunState::ChecksFailed,
        RunState::PrOpen,
        RunState::Failed,
        RunState::Stopped,
        RunState::Landed,
        RunState::Interrupted,
    ] {
        assert_eq!(recovery(&run(state, None, None), None), Recovery::Leave);
    }
    let mut held = run(RunState::Checking, None, Some("s-1"));
    held.pending = Some(Action::Check);
    assert_eq!(
        recovery(&held, None),
        Recovery::Leave,
        "the pipeline has it"
    );
}

#[test]
fn an_agent_that_cannot_be_resumed_is_interrupted_not_failed() {
    let r = run(RunState::Working, Some(Phase::Work), None);
    let Recovery::Interrupt(why) = recovery(&r, None) else {
        panic!("not interrupted");
    };
    assert!(why.contains("never named a session"), "{why}");
    let mut one_shot = run(RunState::Working, Some(Phase::Work), Some("s-1"));
    one_shot.adapter = Adapter::OneShot;
    one_shot.agent = "gemini".into();
    let Recovery::Interrupt(why) = recovery(&one_shot, None) else {
        panic!("not interrupted");
    };
    assert_eq!(why, "gemini cannot resume a session");
}

#[test]
fn a_resumed_turn_that_fails_at_once_is_interrupted() {
    let mut r = run(RunState::Failed, None, Some("s-1"));
    assert!(not_resumed(
        &mut r,
        true,
        Some("No conversation found with session ID")
    ));
    assert_eq!(r.state, RunState::Interrupted);
    assert_eq!(r.pending, None, "its task is kept");
    assert!(
        r.reason
            .as_deref()
            .unwrap()
            .contains("could not resume its agent: No conversation found"),
        "{r:?}"
    );
    let mut later = run(RunState::Failed, None, Some("s-1"));
    assert!(!not_resumed(&mut later, false, Some("boom")), "not resumed");
    assert_eq!(later.state, RunState::Failed);
    let mut ok = run(RunState::Checking, None, Some("s-1"));
    assert!(!not_resumed(&mut ok, true, None), "it did not fail");
}

#[test]
fn only_a_process_running_the_agents_program_is_stopped() {
    assert!(runs(
        "/usr/local/bin/claude -p --resume s-1",
        "/usr/local/bin/claude"
    ));
    assert!(runs("claude -p --resume s-1", "/opt/bin/claude"));
    assert!(runs(
        "C:\\tools\\codex.exe app-server",
        "C:/tools/codex.exe"
    ));
    assert!(!runs("/usr/bin/vim notes.txt", "claude"), "a reused pid");
    assert!(
        !runs("/usr/bin/vim claude.md", "claude"),
        "only the program it runs counts, not its arguments"
    );
    assert!(!runs("/usr/local/bin/claude-helper", "claude"));
    assert!(!runs("anything", ""));
}

#[test]
fn the_first_pid_reported_in_a_phase_is_the_one_stopped() {
    assert_eq!(pinned_pid(None, Some(41)), Some(41), "the host's report");
    assert_eq!(
        pinned_pid(Some(41), Some(7)),
        Some(41),
        "a later report (the agent's own) moves nothing"
    );
    assert_eq!(pinned_pid(Some(41), None), Some(41));
    assert_eq!(pinned_pid(None, None), None);
}
