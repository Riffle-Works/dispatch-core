//! A run whose agent ran out of usage says so, and `run.retry` resumes the
//! same agent session in the same worktree: not a new run.

use serde_json::json;

use super::{Repo, git};

fn bypass() -> serde_json::Value {
    json!({ "mode": "bypassPermissions" })
}

/// Rewrite the fake agent's script for `task`'s runs.
fn rescript(repo: &Repo, task: &str, script: &serde_json::Value) {
    let file = repo.session.home.path().join(format!("script-{task}.json"));
    std::fs::write(file, script.to_string()).unwrap();
}

#[test]
fn a_run_out_of_usage_is_tried_again_in_its_own_session_and_worktree() {
    let repo = Repo::new("");
    let task = repo.task("Add two files", &["src/**"]);
    let out = json!({
        "work": [
            { "write": "src/a.txt", "content": "a\n" },
            { "commit": "Add a.txt" },
        ],
        "fail": "Claude AI usage limit reached|1797458400",
    });
    let id = repo.start(&task, "claude", &out, &bypass());
    let failed = repo.wait_state(&id, "failed");
    assert_eq!(failed["failure"]["kind"], "usage-limit", "{failed}");
    assert_eq!(failed["failure"]["resetsAtMs"], 1_797_458_400_000_i64);
    assert!(
        failed["reason"]
            .as_str()
            .unwrap()
            .contains("ran out of usage"),
        "{failed}"
    );
    let session = failed["agentSession"].as_str().unwrap().to_owned();

    // Needs you: Try again, or Stop.
    let items = repo.call("overseer.attention", &json!({}))["items"].clone();
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item"] == id.as_str())
        .cloned()
        .unwrap_or_default();
    assert_eq!(item["kind"], "usage-limit", "{items}");
    assert_eq!(item["choices"], json!(["retry", "stop"]));
    assert_eq!(item["method"], "run.retry");

    rescript(
        &repo,
        &task,
        &json!({ "when": [{ "contains": "Continue where you left off", "steps": [
            { "write": "src/b.txt", "content": "b\n" },
            { "commit": "Add b.txt" },
        ] }] }),
    );
    let retried = repo.call("run.retry", &json!({ "run": id }));
    assert_eq!(retried["id"], id.as_str());
    assert!(retried.get("failure").is_none(), "{retried}");
    let done = repo.wait_state(&id, "ready");
    assert_eq!(done["agentSession"], session.as_str(), "the same session");
    let branch = done["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["log", "-2", "--format=%s", branch]),
        "Add b.txt\nAdd a.txt",
        "its first commit is kept"
    );
    assert!(
        repo.log_text(&id)
            .contains("tried again; resuming the agent")
    );
}

#[test]
fn only_a_failed_run_is_tried_again() {
    let repo = Repo::new("");
    let task = repo.task("Add a file", &["src/**"]);
    let work = json!({ "work": [
        { "write": "src/a.txt", "content": "a\n" },
        { "commit": "Add a.txt" },
    ] });
    let id = repo.start(&task, "claude", &work, &bypass());
    repo.wait_state(&id, "ready");
    let err = repo.refused("run.retry", &json!({ "run": id }));
    assert!(
        err.contains("is ready: only a failed or interrupted run"),
        "{err}"
    );
    repo.call("run.stop", &json!({ "run": id }));
    repo.wait_state(&id, "stopped");
    let err = repo.refused("run.retry", &json!({ "run": id }));
    assert!(
        err.contains("is stopped: only a failed or interrupted run"),
        "{err}"
    );
}
