//! The run's rules: the fix loop's limit, the path to landing, and caps.

use runner::model::{
    Action, Adapter, Caps, Mode, Policy, Run, RunState, Step, Usage, Usages, advance, reached,
};
use runner::worktree::Worktree;

fn run(state: RunState, round: u32) -> Run {
    Run {
        id: "r-1".into(),
        project: "p".into(),
        task: "t-1".into(),
        agent: "claude".into(),
        adapter: Adapter::Claude,
        mode: Mode::Manual,
        worktree: Worktree {
            path: "/w".into(),
            branch: "b".into(),
            base: "main".into(),
            base_sha: "0".into(),
        },
        state,
        phase: None,
        round,
        session: None,
        agent_session: None,
        cost_usd: 0.0,
        turns: 0,
        tokens: 0,
        caps: Caps::default(),
        writes: Vec::new(),
        reason: None,
        asked: Vec::new(),
        approved_tools: Vec::new(),
        landed: None,
        landed_base: None,
        pending: None,
        usage: Usages::default(),
        model: None,
        created_at_ms: 0,
        updated_at_ms: 0,
    }
}

const POLICY: Policy = Policy {
    fix_cap: 2,
    auto_merge: false,
};

#[test]
fn the_fix_loop_stops_at_its_limit_and_hands_the_task_to_a_person() {
    let found = Step::Reviewed { blocking: 1 };
    let (state, action) = advance(&run(RunState::Reviewing, 0), &found, POLICY);
    assert_eq!(state, RunState::Fixing);
    assert!(matches!(action, Action::Fix { round: 1, .. }));
    let (state, _) = advance(&run(RunState::Reviewing, 1), &found, POLICY);
    assert_eq!(state, RunState::Fixing);
    let (state, action) = advance(&run(RunState::Reviewing, 2), &found, POLICY);
    assert_eq!(state, RunState::NeedsPerson);
    assert!(matches!(action, Action::ToPerson { why } if why.contains("limit of 2 rounds")));
}

#[test]
fn a_clean_run_goes_review_verify_ready_and_lands_once_approved() {
    let done = Step::AgentDone {
        ok: true,
        reason: None,
    };
    assert_eq!(
        advance(&run(RunState::Working, 0), &done, POLICY).0,
        RunState::Reviewing
    );
    let clean = Step::Reviewed { blocking: 0 };
    assert_eq!(
        advance(&run(RunState::Reviewing, 0), &clean, POLICY).1,
        Action::Verify
    );
    let green = Step::Verified {
        ok: true,
        failed: None,
    };
    assert_eq!(
        advance(&run(RunState::Verifying, 0), &green, POLICY).0,
        RunState::Ready
    );
    let auto = Policy {
        auto_merge: true,
        ..POLICY
    };
    assert_eq!(
        advance(&run(RunState::Verifying, 0), &green, auto).1,
        Action::Merge
    );
    assert_eq!(
        advance(&run(RunState::Ready, 0), &Step::Approved, POLICY).1,
        Action::Merge
    );
    assert_eq!(
        advance(&run(RunState::Merging, 0), &Step::Landed, POLICY).1,
        Action::Close
    );
    let conflict = Step::Conflict {
        files: vec!["a".into()],
    };
    assert_eq!(
        advance(&run(RunState::Merging, 0), &conflict, POLICY).0,
        RunState::Fixing
    );
    assert_eq!(
        advance(&run(RunState::Landed, 0), &Step::Approved, POLICY).1,
        Action::Nothing
    );
}

/// A turn that ends on a question waits, neither failed nor a fix round,
/// and an answer resumes it in the state it asked from.
#[test]
fn a_run_that_asks_waits_and_an_answer_resumes_it_where_it_was() {
    let asked = Step::Asked {
        questions: vec!["m-1".into()],
    };
    for from in [RunState::Working, RunState::Fixing] {
        assert_eq!(
            advance(&run(from, 1), &asked, POLICY),
            (RunState::Waiting, Action::Nothing)
        );
    }
    let nothing = Step::Asked {
        questions: Vec::new(),
    };
    assert_eq!(
        advance(&run(RunState::Working, 0), &nothing, POLICY).0,
        RunState::Working
    );
    assert!(
        !RunState::Waiting.is_over(),
        "a waiting run keeps its claim"
    );
    assert_eq!(
        advance(&run(RunState::Waiting, 0), &Step::Answered, POLICY),
        (RunState::Working, Action::Resume)
    );
    // Round 2 is the cap: a resumed fix round is still round 2, not 3.
    assert_eq!(
        advance(&run(RunState::Waiting, 2), &Step::Answered, POLICY),
        (RunState::Fixing, Action::Resume)
    );
    assert_eq!(
        advance(&run(RunState::Ready, 0), &Step::Answered, POLICY).1,
        Action::Nothing
    );
}

#[test]
fn a_persons_word_resumes_a_run_between_turns_only() {
    for state in [RunState::Waiting, RunState::Ready] {
        assert_eq!(
            advance(&run(state, 0), &Step::PersonSaid, POLICY),
            (RunState::Working, Action::Resume),
            "{state:?}"
        );
    }
    assert_eq!(
        advance(&run(RunState::Ready, 1), &Step::PersonSaid, POLICY),
        (RunState::Fixing, Action::Resume)
    );
    for state in [RunState::Working, RunState::Reviewing, RunState::Landed] {
        assert_eq!(
            advance(&run(state, 0), &Step::PersonSaid, POLICY).1,
            Action::Nothing,
            "{state:?}"
        );
    }
}

#[test]
fn caps_say_which_were_reached_each_under_its_own_key() {
    let used = Usage {
        cost_usd: 2.0,
        turns: 3,
        tokens: 0,
    };
    let caps = Caps {
        max_usd: Some(1.5),
        max_turns: None,
    };
    let spend = reached(used, caps);
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0].0, "cap-usd");
    assert!(
        spend[0].1.contains("$2.00, past its $1.50"),
        "{}",
        spend[0].1
    );
    let both = Caps {
        max_usd: Some(1.5),
        max_turns: Some(3),
    };
    let keys: Vec<&str> = reached(used, both).iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, ["cap-usd", "cap-turns"]);
    assert_eq!(reached(used, Caps::default()), Vec::new());
}
