//! The security pass on every run: on by default, it reads each new head
//! before the run is ready, stores what it found on the run, puts it in
//! the pull request, puts high findings in Needs you, and sends the run
//! back with them in one answer. Fake agents and a fake GitHub only.

use serde_json::{Value, json};

use super::Repo;

const VERIFY: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n\
                      landing:\n  pollSeconds: 1\n";

fn high() -> Value {
    json!({ "findings": [{
        "severity": "high", "category": "path-traversal", "title": "Path escapes the root",
        "file": "src/a.txt", "line": 1,
        "why": "A name with `../` reads any file the core can.",
        "fix": "Canonicalize the path and check it stays under the root." }] })
}

fn security_items(repo: &Repo) -> Vec<Value> {
    repo.call("overseer.attention", &json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "security")
        .cloned()
        .collect()
}

#[test]
fn high_findings_reach_the_run_the_pr_and_needs_you_and_go_back_in_one_click() {
    let repo = Repo::with_github(VERIFY);
    let record = repo.dir.join("..").join("argv.json");
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "fix": [{ "write": "src/b.txt", "content": "b\n" }, { "commit": "Fix" }],
        "security": [high(), { "findings": [] }],
        "echoPrompt": true,
        "record": record,
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let open = repo.wait_run(&id, |r| {
        r["state"] == "pr-open" && r["security"]["status"] == "done"
    });
    // Stored on the run, for the commit its pull request carries.
    let pass = &open["security"];
    assert_eq!(pass["head"], open["pr"]["pushed"], "{pass}");
    assert_eq!(
        (pass["model"].as_str(), pass["effort"].as_str()),
        (Some("sonnet"), Some("medium"))
    );
    assert_eq!(pass["findings"][0]["file"], "src/a.txt");
    assert_eq!(pass["findings"][0]["line"], 1);
    // It ran cheap: the last agent started was the pass, on Sonnet.
    let argv: Value = serde_json::from_str(&std::fs::read_to_string(&record).unwrap()).unwrap();
    let argv: Vec<&str> = argv["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let after = |flag: &str| argv[argv.iter().position(|a| *a == flag).unwrap() + 1];
    assert_eq!((after("--model"), after("--effort")), ("sonnet", "medium"));
    // In the pull request's description.
    let body = repo.gh().pull(1).unwrap().body;
    assert!(
        body.contains("**Security review**\n\nA security reviewer (sonnet) read the diff"),
        "{body}"
    );
    assert!(body.contains("1 finding(s), 1 high or critical"), "{body}");
    assert!(
        body.contains("- **high** Path escapes the root (`src/a.txt:1`)"),
        "{body}"
    );
    let log = repo.log_text(&id);
    assert!(
        log.contains("[security] security round 0: 1 finding(s), 1 high or critical"),
        "{log}"
    );
    // In Needs you, beside its pull request: it never blocks a merge.
    let items = security_items(&repo);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["item"], id.as_str());
    assert_eq!(items[0]["choices"], json!(["send-back", "dismiss"]));

    // One answer sends it back with every finding as the reason.
    repo.call(
        "overseer.answer",
        &json!({ "item": id, "choice": "send-back" }),
    );
    let fixed = repo.wait_run(&id, |r| {
        r["state"] == "pr-open" && r["security"]["round"] == 1 && r["security"]["status"] == "done"
    });
    let log = repo.log_text(&id);
    assert!(log.contains("## Security findings"), "{log}");
    assert!(
        log.contains("Path escapes the root at src/a.txt:1"),
        "the agent was given the finding: {log}"
    );
    // The fix's head was reviewed again, and found clean.
    assert_eq!(fixed["security"]["head"], fixed["pr"]["pushed"]);
    assert_eq!(fixed["security"]["findings"], json!([]));
    assert!(security_items(&repo).is_empty(), "nothing high is left");
    // A clean pass gives nothing to send back with.
    let refused = repo.refused("run.sendBack", &json!({ "run": id, "security": true }));
    assert!(refused.contains("no security findings"), "{refused}");
    let body = repo.gh().pull(1).unwrap().body;
    assert!(body.contains("and found nothing"), "{body}");
}

#[test]
fn a_project_can_turn_the_pass_off() {
    let repo = Repo::new(&format!("{VERIFY}review:\n  security: off\n"));
    let task = repo.task("Add a", &["src/**"]);
    let script =
        json!({ "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let ready = repo.wait_state(&id, "ready");
    assert!(ready["security"].is_null(), "{ready}");
    assert!(!repo.log_text(&id).contains("[security]"));
    // Nothing to send back with.
    let refused = repo.refused("run.sendBack", &json!({ "run": id, "security": true }));
    assert!(refused.contains("no security findings"), "{refused}");
}
