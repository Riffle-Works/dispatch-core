//! A task that asks for an answer, not a change: the agent records its
//! report, and the run ends well though it changed no file.

use serde_json::json;

use super::Repo;

const FOUND: &str = "Two TODOs: src/a.rs:3 and src/b.rs:9. No skipped tests.";

#[test]
fn a_run_that_records_a_report_and_changes_nothing_finishes_its_task() {
    let repo = Repo::new("");
    let task = repo.task("Survey the TODOs", &[]);
    let script = json!({ "work": [{ "mcp": "record_report", "arguments": { "text": FOUND } }] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_run(&id, |r| r["state"] == "landed" || r["state"] == "failed");
    assert_eq!(run["state"], "landed", "{run:#}");
    assert_eq!(run["reported"], true, "{run:#}");
    assert_eq!(run["landed"], json!(null), "it merged nothing: {run:#}");

    let mut view = repo.task_view(&task);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while (view["fields"]["status"] != "landed" || !view["claim"].is_null())
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
        view = repo.task_view(&task);
    }
    assert_eq!(view["fields"]["status"], "landed", "{view:#}");
    assert!(view["claim"].is_null(), "its claim is freed: {view:#}");
    assert!(
        view.to_string().contains(FOUND),
        "the task keeps the answer: {view:#}"
    );

    let outcome = repo.call("run.outcome", &json!({ "run": id }));
    assert_eq!(outcome["report"], FOUND, "{outcome:#}");

    let attention = repo.call("overseer.attention", &json!({}));
    let item = attention["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["run"] == id.as_str())
        .unwrap_or_else(|| panic!("{attention:#}"));
    assert_eq!(item["kind"], "reported", "{item:#}");
    assert!(
        item["outcome"]["text"].as_str().unwrap().contains(FOUND),
        "{item:#}"
    );
    assert!(
        !item["todo"].as_str().unwrap().contains(FOUND),
        "never in the report line"
    );
}

#[test]
fn a_run_that_changes_nothing_and_reports_nothing_still_fails() {
    let repo = Repo::new("");
    let task = repo.task("Add a", &["src/**"]);
    let empty = json!({ "mcp": "record_report", "arguments": { "text": "  " } });
    let id = repo.start(
        &task,
        "claude",
        &json!({ "work": [empty] }),
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_run(&id, |r| r["state"] == "landed" || r["state"] == "failed");
    assert_eq!(run["state"], "failed", "{run:#}");
    assert_eq!(
        run["reason"],
        "the agent finished without changing anything"
    );
}

#[test]
fn a_report_beside_a_change_does_not_skip_its_checks() {
    let repo = Repo::new("verifySteps:\n  - name: has-b\n    command: test -f src/b.txt\n");
    let task = repo.task("Add b", &["src/**"]);
    let script = json!({ "work": [
        { "write": "src/a.txt", "content": "a\n" },
        { "commit": "Add a" },
        { "mcp": "record_report", "arguments": { "text": FOUND } },
    ] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "checks-failed");
}
