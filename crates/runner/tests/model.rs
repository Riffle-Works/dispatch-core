//! The run's rules: the fix loop's limit, the path to landing, and caps.

use runner::model::{
    Action, Adapter, Caps, Mode, Policy, Run, RunState, Step, Usage, Usages, advance, capped,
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
        approved_tools: Vec::new(),
        landed: None,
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

#[test]
fn caps_say_which_one_was_reached() {
    let used = Usage {
        cost_usd: 2.0,
        turns: 3,
        tokens: 0,
    };
    let caps = Caps {
        max_usd: Some(1.5),
        max_turns: None,
    };
    assert!(capped(used, caps).unwrap().contains("$2.00 of $1.50"));
    let turns = Caps {
        max_usd: None,
        max_turns: Some(3),
    };
    assert!(capped(used, turns).unwrap().contains("3 of 3 turns"));
    assert_eq!(capped(used, Caps::default()), None);
}
