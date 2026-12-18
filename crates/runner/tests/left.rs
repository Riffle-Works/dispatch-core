//! A core that starts again stops the agent the last core's host left
//! running, and nothing else: a process is stopped only when everything
//! the system shows of it proves it the run's agent. A pid that may since
//! belong to someone's own session is left alone, and the run is
//! interrupted rather than resumed beside it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use runner::left::{Left, Spawned, judge, stop_left};
use terminals::platform::Process;

const BOOT: i64 = 1_700_000_000;
const AT_MS: i64 = 1_700_000_500_000;

fn spawned() -> Spawned {
    Spawned {
        pid: 41,
        parent: Some(40),
        at_ms: Some(AT_MS),
        boot_s: Some(BOOT),
    }
}

fn agent() -> Process {
    Process {
        command: "/usr/local/bin/claude -p --resume s-1".into(),
        parent: Some(1),
        started_s: Some(AT_MS / 1000 - 1),
        cwd: Some(PathBuf::from("/w")),
    }
}

fn judged(s: &Spawned, boot_now: Option<i64>, seen: Option<&Process>) -> Left {
    judge(s, "claude", Path::new("/w"), boot_now, seen)
}

fn unsure(left: &Left, says: &str) {
    let Left::Unsure(why) = left else {
        panic!("not unsure: {left:?}");
    };
    assert!(why.contains(says), "{why}");
}

#[test]
fn the_agent_its_host_left_is_stopped() {
    assert_eq!(judged(&spawned(), Some(BOOT), Some(&agent())), Left::Agent);
    let mut still_its_hosts = agent();
    still_its_hosts.parent = Some(40);
    assert_eq!(
        judged(&spawned(), Some(BOOT), Some(&still_its_hosts)),
        Left::Agent,
        "its parent is the host that reported it"
    );
}

#[test]
fn a_pid_with_no_process_or_another_program_is_gone() {
    assert_eq!(judged(&spawned(), Some(BOOT), None), Left::Gone);
    let mut vim = agent();
    vim.command = "/usr/bin/vim notes.txt".into();
    assert_eq!(judged(&spawned(), Some(BOOT), Some(&vim)), Left::Gone);
}

#[test]
fn after_the_machine_restarted_the_pid_is_never_its_agent() {
    // The person's own claude, in the same worktree, holding the pid.
    assert_eq!(
        judged(&spawned(), Some(BOOT + 3600), Some(&agent())),
        Left::Gone
    );
}

#[test]
fn a_process_started_after_the_spawn_was_recorded_is_left_alone() {
    let mut later = agent();
    later.started_s = Some(AT_MS / 1000 + 60);
    unsure(
        &judged(&spawned(), Some(BOOT), Some(&later)),
        "started after",
    );
    let mut just = agent();
    just.started_s = Some(AT_MS / 1000 + 1);
    assert_eq!(
        judged(&spawned(), Some(BOOT), Some(&just)),
        Left::Agent,
        "ps counts whole seconds"
    );
}

#[test]
fn a_process_outside_the_worktree_is_left_alone() {
    let mut elsewhere = agent();
    elsewhere.cwd = Some(PathBuf::from("/Users/me/code"));
    unsure(
        &judged(&spawned(), Some(BOOT), Some(&elsewhere)),
        "not in its worktree",
    );
    let mut inside = agent();
    inside.cwd = Some(PathBuf::from("/w/sub"));
    unsure(
        &judged(&spawned(), Some(BOOT), Some(&inside)),
        "not in its worktree",
    );
}

#[test]
fn a_process_with_another_parent_is_left_alone() {
    let mut adopted = agent();
    adopted.parent = Some(777);
    unsure(&judged(&spawned(), Some(BOOT), Some(&adopted)), "parent");
}

#[test]
fn what_cannot_be_seen_or_was_not_recorded_is_uncertain() {
    let s = spawned();
    unsure(&judged(&s, None, Some(&agent())), "boot");
    for blind in [
        Process {
            started_s: None,
            ..agent()
        },
        Process {
            cwd: None,
            ..agent()
        },
        Process {
            parent: None,
            ..agent()
        },
    ] {
        assert!(
            matches!(judged(&s, Some(BOOT), Some(&blind)), Left::Unsure(_)),
            "{blind:?}"
        );
    }
    for old in [
        Spawned {
            boot_s: None,
            ..spawned()
        },
        Spawned {
            at_ms: None,
            ..spawned()
        },
        Spawned {
            parent: None,
            ..spawned()
        },
    ] {
        assert!(
            matches!(judged(&old, Some(BOOT), Some(&agent())), Left::Unsure(_)),
            "a pid recorded before its spawn was: {old:?}"
        );
    }
}

/// A real process: proven its agent, it is stopped; in another folder
/// than the run's worktree, it is left running.
#[test]
fn only_a_proven_agent_is_stopped() {
    let home = tempfile::tempdir().unwrap();
    let worktree = home.path().join("w");
    let other = home.path().join("other");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let start = |dir: &Path| {
        Command::new("sleep")
            .arg("60")
            .current_dir(dir)
            .spawn()
            .unwrap()
    };
    std::thread::sleep(Duration::from_millis(10));
    let mut mine = start(&worktree);
    let mut theirs = start(&other);
    let recorded = |pid: u32| Spawned {
        pid,
        parent: Some(std::process::id()),
        at_ms: Some(kernel::now_ms()),
        boot_s: terminals::platform::boot_s(),
    };

    let left = stop_left(&recorded(theirs.id()), "sleep", &worktree);
    assert!(matches!(left, Left::Unsure(_)), "{left:?}");
    assert!(
        terminals::platform::alive(theirs.id()),
        "not its worktree: left running"
    );

    assert_eq!(
        stop_left(&recorded(mine.id()), "sleep", &worktree),
        Left::Agent
    );
    let status = mine.wait().unwrap();
    assert!(!status.success(), "stopped: {status:?}");

    theirs.kill().unwrap();
    theirs.wait().unwrap();
}

#[test]
fn a_run_whose_pid_is_not_proven_its_agent_is_interrupted_not_resumed() {
    use runner::model::{Action, RunState};
    use runner::recover::{Recovery, after_left};
    let unsure = Left::Unsure("it is not in its worktree".into());
    for recovery in [
        Recovery::Resume,
        Recovery::Redo(RunState::Starting, Action::Launch),
    ] {
        let Recovery::Interrupt(why) = after_left(recovery, 41, "claude", &unsure) else {
            panic!("not interrupted");
        };
        assert!(why.contains("pid 41 still runs claude"), "{why}");
        assert!(why.contains("not in its worktree"), "{why}");
        assert!(why.contains("left alone"), "{why}");
    }
    for left in [Left::Gone, Left::Agent] {
        assert_eq!(
            after_left(Recovery::Resume, 41, "claude", &left),
            Recovery::Resume
        );
    }
    assert_eq!(
        after_left(Recovery::Leave, 41, "claude", &unsure),
        Recovery::Leave,
        "a run left to its live host is not touched"
    );
}
