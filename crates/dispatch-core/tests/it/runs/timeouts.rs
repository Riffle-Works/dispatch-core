//! A check slowed by a loaded machine is not killed for it: its limit
//! (`timeoutMinutes`, per verify step) counts only calm machine time. A
//! check that does run out of time timed out, not failed, and runs once more
//! by itself; timing out again leaves the run's checks timed out.
//!
//! The steps here are fake slow ones: `sleep` past a limit of about a second.

use serde_json::{Value, json};

use super::{Repo, git};

/// `timeoutMinutes: 0.02` is 1.2 seconds.
fn config(command: &str) -> String {
    config_within(command, "0.02")
}

fn config_within(command: &str, minutes: &str) -> String {
    format!("verifySteps:\n  - name: slow\n    command: {command}\n    timeoutMinutes: {minutes}\n")
}

fn start(repo: &Repo) -> String {
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "security": [{ "findings": [] }, { "findings": [] }],
    });
    repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    )
}

#[test]
fn a_check_that_times_out_runs_again_by_itself_and_can_pass() {
    // Slow the first time only: the marker outlives the first try.
    let marker = tempfile::tempdir().unwrap();
    let first = marker.path().join("tried");
    let repo = Repo::new(&config(&format!(
        "\"test -f '{0}' || {{ touch '{0}'; sleep 5; }}\"",
        first.display()
    )));
    let id = start(&repo);
    let ready = repo.wait_state(&id, "ready");
    let log = repo.log_text(&id);
    assert!(log.contains("timed out slow"), "{log}");
    assert!(log.contains("runs again by itself"), "{log}");
    assert!(log.contains("passed slow"), "{log}");
    assert!(!log.contains("failed slow"), "never called failed: {log}");
    assert_eq!(ready["checks"][0]["ok"], true, "{ready:#}");
}

#[test]
fn a_check_that_times_out_twice_is_reported_timed_out_not_failed() {
    let repo = Repo::new(&config("sleep 5"));
    let id = start(&repo);
    let run = repo.wait_state(&id, "checks-failed");
    let reason = run["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("timed out"), "{run:#}");
    assert!(!reason.contains("failed"), "{run:#}");
    let check: &Value = &run["checks"][0];
    assert_eq!(
        (check["ok"].clone(), check["timedOut"].clone()),
        (json!(false), json!(true))
    );
    let log = repo.log_text(&id);
    assert_eq!(log.matches("timed out slow").count(), 2, "{log}");
    assert!(!log.contains("failed slow"), "{log}");
}

/// The step itself marks the machine busy, as a loaded machine would be,
/// and runs past its limit: the busy time is not counted, so it finishes.
/// The runner looks at the mark once a second, so up to a second counts as
/// calm at each end; the limit (2.4 seconds) leaves room for both.
#[test]
fn a_slow_check_on_a_busy_machine_is_not_stopped() {
    let repo = Repo::new("");
    let busy = repo.session.home.path().join("check-slots").join("busy");
    let command = format!(
        "\"printf '{{\\\"why\\\":\\\"load\\\",\\\"atMs\\\":%s000}}' $(date +%s) > '{0}'; \
         sleep 5; rm '{0}'\"",
        busy.display()
    );
    std::fs::write(
        repo.dir.join(".dispatch/config.yml"),
        config_within(&command, "0.04"),
    )
    .unwrap();
    git(&repo.dir, &["commit", "-qam", "A slow check"]);
    let id = start(&repo);
    let ready = repo.wait_state(&id, "ready");
    let log = repo.log_text(&id);
    assert!(log.contains("passed slow"), "{log}");
    assert!(!log.contains("timed out"), "{log}");
    assert_eq!(ready["checks"][0]["ok"], true);
}
