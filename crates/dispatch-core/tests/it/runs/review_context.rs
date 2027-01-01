//! The review reads the task's linked spec, past decisions and the
//! project's own criteria, its findings cite where they come from, and
//! under `review.gate: critical` a critical one stops the run for the
//! Overseer like failed checks. The fake reviewer answers only when its
//! prompt holds the texts a case names, so each finding proves what the
//! prompt carried.

use serde_json::json;

use super::Repo;

const CONFIG: &str = "\
review:
  when: always
  gate: critical
  criteria:
    - name: migrations
      prompt: Every migration has a down step.
      severity: critical
      paths: [\"migrations/**\"]
    - name: screenshots
      prompt: UI changes carry before and after screenshots.
      severity: minor
      paths: [\"ui/**\"]
";

const CRITERION: &str = "Sessions expire after one hour of idle time.";

#[test]
fn a_review_cites_the_linked_spec_and_a_matching_criterion_and_its_gate_stops_the_run() {
    let repo = Repo::new(CONFIG);
    let task = repo.task("Add session tokens", &[]);
    let spec = format!("# Session spec\n\n## Acceptance criteria\n\n- {CRITERION}\n");
    repo.call(
        "doc.create",
        &json!({ "project": "p", "title": "Session spec", "body": spec,
                 "links": [{ "target": format!("task:{task}"), "rel": "spec" }] }),
    );
    repo.call(
        "memory.save",
        &json!({ "project": "p", "kind": "decision", "title": "Session tokens are opaque",
                 "body": "We store session tokens server side; never JWT." }),
    );
    let spec_finding = json!({
        "severity": "important", "title": "Sessions never expire",
        "detail": "Nothing expires a session.", "file": "migrations/001.sql",
        "source": "spec:session-spec#acceptance-criteria", "quote": CRITERION,
    });
    // The reviewer says minor; the project's criterion says critical.
    let criterion_finding = json!({
        "severity": "minor", "title": "No down migration",
        "detail": "001.sql cannot be rolled back.", "file": "migrations/001.sql",
        "source": "criterion:migrations", "quote": "Every migration has a down step.",
    });
    let script = json!({
        "echoPrompt": true,
        "work": [{ "write": "migrations/001.sql", "content": "CREATE TABLE sessions (id TEXT);\n" },
                 { "commit": "Sessions" }],
        "reviewWhen": [{
            "contains": [CRITERION, "criterion `migrations` (critical)",
                         "Session tokens are opaque", "## Linked docs"],
            "findings": [spec_finding, criterion_finding],
        }],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "checks-failed");
    assert!(
        run["reason"]
            .as_str()
            .unwrap()
            .starts_with("the review gate stopped it (1 critical finding(s))"),
        "{run}"
    );
    assert!(run["pr"].is_null(), "no pull request opens: {run}");

    let listed = repo.call("run.findings", &json!({ "run": id }));
    let reviewed = &listed["runs"][0];
    assert_eq!(reviewed["gated"], true, "{listed}");
    let findings = reviewed["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{listed}");
    assert_eq!(
        findings[0]["source"],
        "spec:session-spec#acceptance-criteria"
    );
    assert_eq!(
        findings[0]["quote"], CRITERION,
        "the spec section is quoted"
    );
    assert_eq!(findings[1]["source"], "criterion:migrations");
    assert_eq!(
        findings[1]["severity"], "critical",
        "the criterion's severity wins"
    );

    let log = repo.log_text(&id);
    assert!(
        log.contains("[verify] failed review: the review gate"),
        "{log}"
    );
    assert!(log.contains("with a linked doc section"), "{log}");
    assert!(
        log.contains("1 criteria"),
        "only the criterion whose paths match: {log}"
    );

    // The Overseer is flagged as for failed checks.
    let items = repo.call("overseer.attention", &json!({}))["items"].clone();
    let flagged = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item"] == id.as_str())
        .cloned()
        .unwrap_or_default();
    assert_eq!(flagged["kind"], "checks-failed", "{items}");

    // Sent back, the agent is told what the gate stopped on, and the next
    // round is reviewed again.
    repo.call(
        "run.sendBack",
        &json!({ "run": id, "why": "fix the review's findings" }),
    );
    repo.wait_run(&id, |r| r["round"] == 1 && r["state"] == "checks-failed");
    let log = repo.log_text(&id);
    let fix = &log[log.find("You are sent back: fix the review").expect(&log)..];
    assert!(fix.contains("## What failed"), "{log}");
    assert!(
        fix.contains("- No down migration [criterion:migrations]: 001.sql cannot be rolled back."),
        "{log}"
    );
    assert!(fix.contains("review round 1"), "reviewed again: {log}");
}

#[test]
fn without_a_gate_a_critical_finding_still_opens_the_run() {
    let repo = Repo::new("review: true\n");
    let task = repo.task("Anything", &[]);
    let script = json!({
        "work": [{ "write": "a.txt", "content": "a\n" }, { "commit": "A" }],
        "reviews": [{ "findings": [{ "severity": "critical", "title": "Bad", "detail": "Bad." }] }],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_run(&id, |r| {
        r["verdict"].is_string() && r["state"] != "reviewing"
    });
    assert_eq!(run["state"], "ready", "{run}");
    let listed = repo.call("run.findings", &json!({ "project": "p" }));
    assert_eq!(listed["runs"][0]["gated"], false, "{listed}");
    assert_eq!(listed["runs"][0]["findings"][0]["title"], "Bad");
}

#[test]
fn a_commit_the_gate_stopped_on_never_merges_through_its_open_pull_request() {
    let repo = Repo::with_github(
        "review:\n  when: false\n  gate: critical\n  security: false\nlanding:\n  pollSeconds: 1\n",
    );
    let task = repo.task("Anything", &[]);
    let bad = json!({ "findings": [{ "severity": "critical", "title": "Bad", "detail": "Bad." }] });
    let script = json!({
        "work": [{ "write": "a.txt", "content": "a\n" }, { "commit": "A" }],
        "fix": [{ "say": "Nothing to change." }],
        "reviews": [bad],
    });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "pr-open");
    repo.call("run.review", &json!({ "run": id }));
    repo.wait_state(&id, "checks-failed");
    let refused = repo.refused("run.merge", &json!({ "run": id }));
    assert!(refused.contains("the review gate stopped it"), "{refused}");

    // Sent back, its agent changes nothing: the same commit is still held.
    repo.call("run.sendBack", &json!({ "run": id, "why": "fix it" }));
    repo.wait_run(&id, |r| r["round"] == 1 && r["state"] == "pr-open");
    let refused = repo.refused("run.merge", &json!({ "run": id }));
    assert!(refused.contains("the review gate stopped it"), "{refused}");
}
