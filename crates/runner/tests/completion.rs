//! What the end of an agent's turn means, and when a run may merge.

use runner::completion::{
    Completion, HoldKind, Left, MAX_RESUMES, MAX_WAITS, Next, Stated, blocks, read,
};
use runner::jobs::{Job, JobKind, JobState};
use runner::model::{Phase, Run, RunState, Step, Usages, advance, take};
use serde_json::json;

fn stated(done: bool, head: &str, session: &str) -> Stated {
    Stated {
        done,
        left: (!done).then(|| "the tests".to_owned()),
        head: head.into(),
        session: session.into(),
        at_ms: 0,
    }
}

fn job(id: &str, kind: JobKind) -> Job {
    Job {
        id: id.into(),
        kind,
        command: "just check".into(),
        state: JobState::Queued,
        since_ms: 0,
    }
}

/// Turn `t2` ended at commit `b`, leaving `jobs`.
fn left(jobs: Vec<Job>) -> Left {
    Left {
        session: "t2".into(),
        head: "b".into(),
        clean: true,
        jobs,
    }
}

fn saying(stated: Option<Stated>) -> Completion {
    Completion {
        stated,
        ..Completion::default()
    }
}

fn run(completion: Option<Completion>) -> Run {
    let mut run: Run = serde_json::from_value(json!({
        "id": "r-1", "project": "p", "task": "t-1", "agent": "claude", "adapter": "claude",
        "mode": "manual", "state": "ready", "phase": null, "round": 0, "session": "t9",
        "agentSession": "s", "costUsd": 0.0, "turns": 0, "tokens": 0,
        "caps": { "maxUsd": null, "maxTurns": null }, "writes": [], "reason": null,
        "approvedTools": [], "landed": null, "pending": null,
        "worktree": { "path": "/w", "branch": "b", "base": "main", "baseSha": "0" },
        "usage": serde_json::to_value(Usages::default()).unwrap(), "model": null,
        "createdAtMs": 0, "updatedAtMs": 0
    }))
    .unwrap();
    run.completion = completion;
    run
}

#[test]
fn only_an_agent_that_says_it_is_done_goes_on_to_its_checks() {
    let mut done = saying(Some(stated(true, "b", "t2")));
    assert_eq!(done.turn_ended(left(vec![])), Next::Check);
    let mut not = saying(Some(stated(false, "b", "t2")));
    for _ in 0..MAX_RESUMES {
        assert_eq!(not.turn_ended(left(vec![])), Next::Finish);
    }
    let Next::Hold(hold) = not.turn_ended(left(vec![])) else {
        panic!("it is resumed only so often");
    };
    assert_eq!(hold.kind, HoldKind::Unfinished);
}

#[test]
fn silence_is_asked_about_once_then_shown() {
    let mut c = Completion::default();
    assert_eq!(c.turn_ended(left(vec![])), Next::Ask);
    let Next::Hold(hold) = c.turn_ended(left(vec![])) else {
        panic!("asked once");
    };
    assert_eq!(hold.kind, HoldKind::Unconfirmed);
}

#[test]
fn done_holds_only_while_the_work_is_as_it_was() {
    // Said in an earlier turn, and nothing changed since.
    assert_eq!(
        saying(Some(stated(true, "b", "t1"))).turn_ended(left(vec![])),
        Next::Check
    );
    // Commits since, in a later turn or in the same one.
    for session in ["t1", "t2"] {
        let mut c = saying(Some(stated(true, "a", session)));
        assert_eq!(c.turn_ended(left(vec![])), Next::Ask, "{session}");
        assert_eq!(c.stated, None);
    }
    // Changed files nobody committed since.
    let dirty = Left {
        clean: false,
        ..left(vec![])
    };
    assert_eq!(
        saying(Some(stated(true, "b", "t1"))).turn_ended(dirty),
        Next::Ask
    );
    // "Not done" was about the turn before.
    assert_eq!(
        saying(Some(stated(false, "b", "t1"))).turn_ended(left(vec![])),
        Next::Ask
    );
}

#[test]
fn a_job_left_queued_is_waited_on_whatever_the_agent_says() {
    for said in [
        None,
        Some(stated(true, "b", "t2")),
        Some(stated(false, "b", "t2")),
    ] {
        let mut c = saying(said);
        assert_eq!(
            c.turn_ended(left(vec![job("1", JobKind::Slot)])),
            Next::Wait
        );
        assert_eq!(c.waiting.len(), 1);
        assert_eq!(c.resumed, 0, "waiting is not a retry");
    }
}

#[test]
fn a_server_left_on_holds_up_only_an_agent_that_is_not_done() {
    let server = || left(vec![job("g", JobKind::Background)]);
    assert_eq!(
        saying(Some(stated(true, "b", "t2"))).turn_ended(server()),
        Next::Check
    );
    assert_eq!(Completion::default().turn_ended(server()), Next::Wait);
}

#[test]
fn a_job_the_agent_was_told_of_is_not_waited_on_again() {
    let mut c = saying(Some(stated(true, "b", "t2")));
    c.told = vec!["1".into()];
    assert_eq!(
        c.turn_ended(left(vec![job("1", JobKind::Slot)])),
        Next::Check
    );
}

#[test]
fn a_job_it_waited_on_is_still_told_after_its_person_spoke() {
    let mut c = Completion {
        waiting: vec![job("1", JobKind::Slot)],
        ..Completion::default()
    };
    c.outside();
    assert_eq!(c.turn_ended(left(vec![])), Next::Wait);
}

#[test]
fn a_run_does_not_wait_on_new_jobs_for_good() {
    let mut c = Completion::default();
    for n in 0..MAX_WAITS {
        let jobs = vec![job(&n.to_string(), JobKind::Slot)];
        assert_eq!(c.turn_ended(left(jobs)), Next::Wait);
        c.waiting.clear();
    }
    let last = c.turn_ended(left(vec![job("last", JobKind::Slot)]));
    assert!(matches!(last, Next::Hold(_)), "{last:?}");
}

#[test]
fn nothing_merges_until_the_agent_is_done() {
    assert_eq!(blocks(&run(None)), None, "a run from before is as it was");
    assert_eq!(
        blocks(&run(Some(saying(Some(stated(true, "b", "t2")))))),
        None
    );
    let why = |c| blocks(&run(Some(c))).unwrap();
    assert!(why(Completion::default()).contains("has not said"));
    assert!(why(saying(Some(stated(false, "b", "t2")))).contains("not done"));
    let mut waiting = saying(Some(stated(true, "b", "t2")));
    waiting.waiting = vec![job("1", JobKind::Slot)];
    assert!(why(waiting).contains("just check"));
    let mut held = saying(Some(stated(true, "b", "t2")));
    held.stop(HoldKind::Unfinished);
    assert!(why(held).contains("unfinished"));
}

#[test]
fn a_send_back_clears_what_the_agent_said_even_on_a_run_from_before() {
    for before in [None, Some(saying(Some(stated(true, "b", "t2"))))] {
        let mut r = run(before);
        take(&mut r, &Step::SentBack);
        assert_eq!(r.state, RunState::Fixing);
        assert!(blocks(&r).is_some());
    }
}

#[test]
fn a_word_resumes_a_run_that_waits_on_a_job_and_no_other_working_run() {
    let mut r = run(Some(Completion::default()));
    r.state = RunState::Working;
    assert_eq!(
        advance(&r, &Step::PersonSaid).1,
        runner::model::Action::Nothing
    );
    r.completion.as_mut().unwrap().waiting = vec![job("1", JobKind::Slot)];
    assert_eq!(
        advance(&r, &Step::PersonSaid).1,
        runner::model::Action::Resume
    );
    assert!(runner::person::between_turns(&r));
    assert_eq!(
        runner::recover::recovery(&r, None),
        runner::recover::Recovery::Leave,
        "a core that restarts leaves it waiting"
    );
}

#[test]
fn a_statement_says_what_is_left_or_that_nothing_is() {
    let read = |entry, phase| read(&entry, phase, "b".into(), "t2".into(), 0);
    assert!(read(json!({ "done": true }), Phase::Work).unwrap().done);
    let left = read(json!({ "done": false, "left": " tests " }), Phase::Fix).unwrap();
    assert_eq!(left.left.as_deref(), Some("tests"));
    for bad in [
        json!({}),
        json!({ "done": "yes" }),
        json!({ "done": false }),
        json!({ "done": false, "left": " " }),
        json!({ "done": true, "left": "tests" }),
        json!({ "done": false, "left": 3 }),
    ] {
        assert!(read(bad.clone(), Phase::Work).is_err(), "{bad}");
    }
    assert!(read(json!({ "done": true }), Phase::Review).is_err());
}
