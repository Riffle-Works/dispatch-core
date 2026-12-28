//! What becomes of a run's own checks when the run or the core moves on
//! under them: their processes end, their slot is free, what they came to
//! is ignored, and nothing is done twice.

use std::io::{BufRead, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::Repo;
use super::aside::{Lab, bypass, commits, wait_until};
use crate::common::{alive, kill};

fn gone(pids: &[u32]) {
    wait_until(|| !pids.iter().any(|p| alive(*p)));
}

fn core_pid(repo: &Repo) -> u32 {
    std::fs::read_to_string(repo.session.dir().join("core.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[test]
fn stopping_a_run_ends_its_check_frees_the_slot_and_ignores_the_result() {
    let lab = Lab::new(false, &[]);
    let (id, pids) = lab.slow();
    let task = lab.repo.run(&id)["task"].as_str().unwrap().to_owned();
    // It waits behind the check that is about to be stopped.
    let next = lab.start("next");
    lab.repo
        .wait_run(&next, |r| r["reason"] == "waiting for a check slot");

    lab.repo.call("run.stop", &json!({ "run": id }));
    gone(&pids);
    lab.repo.wait_state(&next, "ready");
    let ended = format!("Run {id} ended: stopped by a person");
    wait_until(|| lab.repo.task_view(&task).to_string().contains(&ended));

    // The same task starts again, beside nothing of the old run.
    let again = lab
        .repo
        .start(&task, "claude", &commits("again"), &bypass());
    lab.repo.wait_state(&again, "ready");

    let run = lab.repo.run(&id);
    assert_eq!(run["state"], "stopped", "{run:#}");
    assert_eq!(run["reason"], "stopped by a person", "{run:#}");
    assert!(
        run["checks"].as_array().is_none_or(Vec::is_empty),
        "{run:#}"
    );
    let log = lab.repo.log_text(&id);
    assert!(
        !log.contains("[verify]") && !log.contains("[error]"),
        "{log}"
    );
    let said = lab.repo.task_view(&task).to_string();
    assert_eq!(said.matches(&ended).count(), 1, "released once: {said}");
}

/// What a client is told of a run stopped under its check and of the one
/// checked after it: every event once and in order, nothing of the stopped
/// check, and no run done before its checks are.
#[test]
fn a_client_sees_a_stopped_check_and_the_next_in_order() {
    let lab = Lab::new(false, &[]);
    let (id, pids) = lab.slow();
    let next = lab.start("next");
    lab.repo
        .wait_run(&next, |r| r["reason"] == "waiting for a check slot");
    let (mut reader, mut writer) = lab.repo.session.operator_socket();
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}}"#
    )
    .unwrap();
    let mut read = || -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let mut seq = read()["result"]["seq"].as_u64().unwrap();
    lab.repo.call("run.stop", &json!({ "run": id }));

    let (mut stopped, mut other) = (Vec::new(), Vec::new());
    while other.last() != Some(&json!("ready")) {
        let message = read();
        if message["method"] != "event" {
            continue;
        }
        let event = &message["params"];
        seq += 1;
        assert_eq!(event["seq"], seq);
        let run = &event["run"];
        if event["type"] != "run.changed" {
            continue;
        }
        if run["id"] == id.as_str() {
            assert!(run["checks"].as_array().is_none_or(Vec::is_empty));
            stopped.push(run["state"].clone());
        } else if run["id"] == next.as_str() {
            if run["state"] == "ready" {
                assert_eq!(run["checks"][0]["ok"], true, "{run:#}");
                gone(&pids);
            }
            other.push(run["state"].clone());
        }
    }
    assert!(
        !stopped.is_empty() && stopped.iter().all(|s| s == "stopped"),
        "{stopped:?}"
    );
    other.dedup();
    assert_eq!(other, ["checking", "reviewing", "ready"]);
}

#[test]
fn a_run_whose_pull_request_merges_under_its_check_closes_once_the_check_ended() {
    let lab = Lab::new(true, &[]);
    let id = lab.start("a");
    let open = lab.repo.wait_state(&id, "pr-open");
    lab.repo
        .call("run.message", &json!({ "run": id, "text": "make it slow" }));
    let pids = lab.checking(1);

    lab.repo.gh().merge(1);
    gone(&pids);
    wait_until(|| {
        lab.repo
            .log_text(&id)
            .contains("worktree and branch removed")
    });
    assert!(!Path::new(open["worktree"]["path"].as_str().unwrap()).exists());
    let run = lab.repo.run(&id);
    assert_eq!(run["state"], "landed", "{run:#}");
    let log = lab.repo.log_text(&id);
    assert_eq!(log.matches("task closed").count(), 1, "{log}");
    assert_eq!(log.matches("[verify]").count(), 1, "its first check: {log}");
    // The slot is free.
    let next = lab.start("next");
    lab.repo.wait_state(&next, "pr-open");
}

#[test]
fn a_message_and_a_review_asked_under_its_check_wait_for_it_and_go_once() {
    let lab = Lab::new(false, &[]);
    let (id, pids) = lab.slow();
    let sent = lab
        .repo
        .call("run.message", &json!({ "run": id, "text": "Look again." }));
    assert_eq!(sent["state"], "queued", "{sent}");
    lab.repo.call("run.review", &json!({ "run": id }));
    std::thread::sleep(Duration::from_secs(2));
    assert!(pids.iter().all(|p| alive(*p)), "its check goes on");

    lab.go();
    let done = lab.repo.wait_run(&id, |r| {
        r["state"] == "ready" && lab.repo.log_text(&id).matches("passed gate").count() == 2
    });
    assert!(done["verdict"].is_string(), "it was reviewed: {done:#}");
    let log = lab.repo.log_text(&id);
    assert_eq!(
        log.matches("prompt: # Your person says").count(),
        1,
        "{log}"
    );
    assert_eq!(log.matches("[review] review round").count(), 1, "{log}");
}

/// A core killed under a check leaves none of its processes, even before the
/// next core; that one runs the check again.
#[test]
fn a_core_killed_under_a_check_leaves_no_process_and_no_held_slot() {
    let lab = Lab::new(false, &[]);
    let (id, pids) = lab.slow();
    kill(core_pid(&lab.repo));
    gone(&pids);
    let _ = std::fs::remove_file(lab.repo.session.socket());
    drop(lab.hold(0));

    // The next core, started by this call, checks it again.
    lab.repo.run(&id);
    let again = lab.checking(2);
    assert!(again.iter().all(|p| alive(*p)));
    lab.go();
    lab.repo.wait_state(&id, "ready");
    let log = lab.repo.log_text(&id);
    assert!(log.contains("running its checks again"), "{log}");
    assert_eq!(log.matches("passed gate").count(), 1, "{log}");
}

#[test]
fn a_core_stops_at_once_under_a_check_and_the_next_checks_again() {
    let lab = Lab::new(false, &[]);
    let (id, pids) = lab.slow();
    let pid = core_pid(&lab.repo);
    let began = Instant::now();
    lab.repo.session.run(&["core", "stop"]);
    wait_until(|| !alive(pid));
    assert!(began.elapsed() < Duration::from_secs(10), "it did not wait");
    gone(&pids);

    lab.go();
    let done = lab.repo.wait_state(&id, "ready");
    assert_eq!(done["checks"][0]["ok"], true, "{done:#}");
}

/// A check whose own child holds its output open past the limit: it timed
/// out, as said today, and nothing of it is left.
#[test]
fn a_check_that_hangs_times_out_frees_the_slot_and_leaves_nothing() {
    let config = "security:\n  when: never\nverifySteps:\n  - name: hang\n    command: \
        'if [ -f src/slow.txt ]; then sleep 300 & echo \"$$ $!\" >> \"$ASIDE/pids\"; fi'\n    \
        timeoutMinutes: 0.02\n";
    let lab = Lab::with(config, false, &[]);
    let id = lab.start("slow");
    let first = lab.checking(1);
    let run = lab.repo.wait_state(&id, "checks-failed");
    assert_eq!(
        run["reason"],
        "check `hang` timed out, and again when run by itself: it was stopped by its time \
         limit (`timeoutMinutes`)"
    );
    gone(&first);
    gone(&lab.checking(2));
    let next = lab.start("next");
    lab.repo.wait_state(&next, "ready");
}

/// A check that cannot start at all: the run fails with what stopped it, and
/// the next run is checked.
#[test]
fn a_check_that_cannot_start_fails_its_run_and_frees_the_slot() {
    let lab = Lab::new(false, &[]);
    let held = lab.hold(0);
    let id = lab.start("a");
    let waiting: Value = lab
        .repo
        .wait_run(&id, |r| r["reason"] == "waiting for a check slot");
    std::fs::remove_dir_all(waiting["worktree"]["path"].as_str().unwrap()).unwrap();
    drop(held);
    let failed = lab.repo.wait_state(&id, "failed");
    let why = failed["reason"].as_str().unwrap();
    assert!(why.starts_with("the runner could not go on: git "), "{why}");
    let next = lab.start("next");
    lab.repo.wait_state(&next, "ready");
}
