//! Heavy-job pacing: a run's checks take one of the machine's check slots
//! (one by default), shared by every core of this home. A run that finds
//! none free waits, saying so, and checks once one frees.

use std::fs::File;

use serde_json::json;

use super::Repo;

const VERIFY: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n";

#[test]
fn a_run_waits_for_a_free_check_slot_and_says_so() {
    let repo = Repo::new(VERIFY);
    // Another core of this home is checking: it holds the only slot.
    let dir = repo.session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();

    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let waiting = repo.wait_run(&id, |r| r["reason"] == "waiting for a check slot");
    assert_eq!(waiting["state"], "checking", "{waiting:#}");
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(
        repo.run(&id)["state"],
        "checking",
        "still waiting while held"
    );
    let log = repo.log_text(&id);
    assert_eq!(
        log.matches("waiting for a check slot").count(),
        1,
        "said once: {log}"
    );
    assert!(!log.contains("passed has-a"), "{log}");

    drop(held);
    let ready = repo.wait_state(&id, "ready");
    assert_ne!(ready["reason"], "waiting for a check slot", "{ready:#}");
    assert!(repo.log_text(&id).contains("passed has-a"));
}
