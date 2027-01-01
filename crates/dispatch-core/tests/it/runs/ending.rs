//! How a run ends when something is in the way: what cannot be done is said
//! once, its task is free, and no other run is held up.

use serde_json::{Value, json};

use super::{Repo, git};

const VERIFY: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n\
                      landing:\n  pollSeconds: 1\n";

fn writes_a() -> Value {
    json!({ "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] })
}

fn bypass() -> Value {
    json!({ "mode": "bypassPermissions" })
}

/// Wait until no run holds `task`.
fn freed(repo: &Repo, task: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let claims = repo.call("events.subscribe", &json!({}))["claims"].clone();
        let of_task = |c: &Value| c["task"] == task;
        if !claims.as_array().unwrap().iter().any(of_task) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "still claimed: {claims}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Settings that stop parsing fail the run that needs them, once. Its task
/// is free as soon as they are fixed, and the next run works.
#[test]
fn a_run_whose_settings_break_ends_once_and_holds_up_no_other() {
    let repo = Repo::new(VERIFY);
    let dir = repo.session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = std::fs::File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();
    let task = repo.task("Add a", &["src/**"]);
    let id = repo.start(&task, "claude", &writes_a(), &bypass());
    repo.wait_run(&id, |r| r["reason"] == "waiting for a check slot");

    let config = repo.dir.join(".dispatch/config.yml");
    let good = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, "verifySteps: [\n").unwrap();
    repo.wait_state(&id, "failed");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let log = repo.log_text(&id);
    assert_eq!(log.matches("could not go on").count(), 1, "{log}");
    assert_eq!(log.matches("what ends it waits").count(), 1, "{log}");

    std::fs::write(&config, good).unwrap();
    drop(held);
    freed(&repo, &task);
    let next = repo.start(&task, "claude", &writes_a(), &bypass());
    repo.wait_state(&next, "ready");
}

/// A merged run has landed, also when git will not remove its worktree.
#[test]
fn a_landed_run_stays_landed_when_its_worktree_cannot_be_removed() {
    let repo = Repo::with_github(VERIFY);
    let task = repo.task("Add a", &["src/**"]);
    let id = repo.start(&task, "claude", &writes_a(), &bypass());
    let open = repo.wait_state(&id, "pr-open");
    let path = open["worktree"]["path"].as_str().unwrap();
    git(&repo.dir, &["worktree", "lock", path]);
    repo.call("run.merge", &json!({ "run": id }));
    repo.wait_run(&id, |_| {
        repo.log_text(&id)
            .contains("its worktree could not be removed")
    });
    let run = repo.run(&id);
    assert_eq!(run["state"], "landed", "{run:#}");
    freed(&repo, &task);
}

/// A run whose terminal never started gives its task back.
#[test]
fn a_run_that_cannot_start_frees_its_task() {
    let repo = Repo::new(VERIFY);
    // Its folder is gone before its terminal opens there.
    let hook = repo.dir.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nrm -rf \"$PWD\"\n").unwrap();
    let chmod = std::process::Command::new("chmod")
        .arg("+x")
        .arg(&hook)
        .status()
        .unwrap();
    assert!(chmod.success());
    let task = repo.task("Add a", &["src/**"]);
    repo.refused(
        "run.start",
        &json!({ "project": "p", "task": task, "agent": "claude", "program": super::FAKE }),
    );
    let runs = repo.call("run.list", &json!({ "project": "p", "all": true }));
    let run = &runs["runs"][0];
    assert_eq!(run["state"], "failed", "{runs:#}");
    assert!(
        run["reason"]
            .as_str()
            .unwrap()
            .starts_with("its terminal did not start"),
        "{runs:#}"
    );
    freed(&repo, &task);
}
