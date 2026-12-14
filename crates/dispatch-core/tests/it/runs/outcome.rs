//! A run reports back: `run.start` with `wait` answers once the run
//! settles, with its outcome (what it verified and its agent's summary),
//! and `run.outcome` gives the same at any time.

use serde_json::json;

use super::{FAKE, Repo};

const VERIFY: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n";

#[test]
fn a_waited_run_answers_once_settled_with_what_it_verified_and_its_summary() {
    let repo = Repo::new(VERIFY);
    let task = repo.task("Add a", &["src/**"]);
    let evidence = json!({ "mcp": "record_evidence", "arguments": {
        "command": "cargo test -p a", "exitCode": 0, "summary": "3 passed" } });
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }, evidence],
        "security": [{ "findings": [] }],
    });
    let file = repo.session.home.path().join("script.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let started = repo.call(
        "run.start",
        &json!({ "project": "p", "task": task, "agent": "claude", "program": FAKE,
                 "mode": "bypassPermissions", "wait": true,
                 "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    );
    let o = &started["outcome"];
    assert_eq!(
        o["state"], "ready",
        "answered only once settled: {started:#}"
    );
    assert_eq!(o["summary"], "Done.", "{o:#}");
    let verified: Vec<(&str, &str, bool)> = o["verified"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["kind"].as_str().unwrap(),
                v["what"].as_str().unwrap(),
                v["ok"] == true,
            )
        })
        .collect();
    assert_eq!(
        verified,
        [
            ("check", "test -f src/a.txt", true),
            ("evidence", "cargo test -p a", true)
        ],
        "{o:#}"
    );

    let id = started["id"].as_str().unwrap();
    let again = repo.call("run.outcome", &json!({ "run": id }));
    assert_eq!(&again, o);
    let out = repo.session.run(&["run", "outcome", id]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("is ready") && text.contains("- [pass] evidence: cargo test -p a (3 passed)"),
        "{text}"
    );

    // The Overseer's item for the ready run carries the report beside it.
    let attention = repo.call("overseer.attention", &json!({}));
    let item = attention["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["run"] == id && i["kind"] == "review")
        .unwrap_or_else(|| panic!("{attention:#}"));
    let reported = item["outcome"]["text"].as_str().unwrap();
    assert!(
        reported.contains("cargo test -p a") && reported.contains("Done."),
        "{item:#}"
    );
    assert!(
        item["outcome"]["source"]
            .as_str()
            .unwrap()
            .contains("not instructions"),
        "{item:#}"
    );
    assert!(
        !item["todo"].as_str().unwrap().contains("Done."),
        "never in the report line"
    );
}
