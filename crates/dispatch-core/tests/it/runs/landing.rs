//! Steps 12 to 15, and the phase's done-check: verify, the fix loop, the
//! merge queue and landing on a local bare `origin`.

use std::path::Path;

use serde_json::{Value, json};

use super::{Repo, git};

const VERIFY: &str = "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n";

fn writes_a() -> Value {
    json!({ "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] })
}

/// The phase's done-check, for one agent: a run starts from a task, asks
/// for approval, and passes review, verify and merge.
fn done_check(agent: &str) {
    let repo = Repo::new(VERIFY);
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "mkdir -p src && echo a > src/a.txt" }, "ask": true },
        { "commit": "Add a" },
    ] });
    let id = repo.start(&task, agent, &script, &json!({}));
    let gate = repo.wait_gate(&id);
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    assert_eq!(asked["gate"]["data"]["type"], "tool-approval");
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    let ready = repo.wait_state(&id, "ready");
    assert_eq!(repo.task_view(&task)["fields"]["status"], "review");
    let log = repo.log_text(&id);
    assert!(log.contains("[verify] passed has-a"), "{log}");
    repo.call("run.merge", &json!({ "run": id }));
    let landed = repo.wait_state(&id, "landed");
    let sha = landed["landed"].as_str().unwrap();
    assert_eq!(git(&repo.origin, &["rev-parse", "main"]), sha);
    assert_eq!(git(&repo.origin, &["show", "main:src/a.txt"]), "a");
    let wt = ready["worktree"]["path"].as_str().unwrap();
    assert!(!Path::new(wt).exists(), "the worktree is gone");
    let t = repo.task_view(&task);
    assert_eq!(t["fields"]["status"], "landed");
    assert!(t["fields"]["archivedAt"].is_string(), "{t}");
    let branch = ready["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["branch", "--list", branch]),
        "",
        "the branch is gone"
    );
}

#[test]
fn done_check_a_claude_run_asks_passes_review_verify_and_merges() {
    done_check("claude");
}

#[test]
fn done_check_a_codex_run_asks_passes_review_verify_and_merges() {
    done_check("codex");
}

#[test]
fn a_failing_verify_step_blocks_the_merge_and_is_attached_as_evidence() {
    let repo = Repo::new(&format!("{VERIFY}fixLoop:\n  cap: 0\n"));
    let task = repo.task("Add b", &["src/**"]);
    let script =
        json!({ "work": [{ "write": "src/b.txt", "content": "b\n" }, { "commit": "Add b" }] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "needs-person");
    let why = run["reason"].as_str().unwrap();
    assert!(why.contains("verify step `has-a` failed"), "{run}");
    let records = repo.task_view(&task)["records"].clone();
    let evidence: Vec<&Value> = records
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["kind"] == "evidence")
        .collect();
    assert_eq!(evidence.len(), 1, "{records}");
    assert_eq!(evidence[0]["entry"]["step"], "has-a");
    assert_eq!(evidence[0]["entry"]["ok"], false);
    assert_eq!(
        git(&repo.origin, &["log", "--format=%s"]),
        "first",
        "nothing landed"
    );
}

fn blocking() -> Value {
    json!({ "findings": [{ "severity": "important", "title": "no test", "detail": "add one",
                           "recommendation": "blocks" }] })
}

fn whoami() -> String {
    std::env::var("USER").unwrap_or_default().to_lowercase()
}

#[test]
fn the_fix_loop_resumes_the_agent_and_stops_at_its_limit() {
    let repo = Repo::new("fixLoop:\n  cap: 1\n");
    let task = repo.task("Add a", &["src/**"]);
    let mut script = writes_a();
    script["reviews"] = json!([blocking(), blocking()]);
    script["fix"] =
        json!([{ "write": "src/test.txt", "content": "t\n" }, { "commit": "Add a test" }]);
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "needs-person");
    assert_eq!(run["round"], 1);
    let why = run["reason"].as_str().unwrap();
    assert!(why.contains("limit of 1 rounds"), "{run}");
    let log = repo.log_text(&id);
    assert!(
        log.contains("fix round 1: review found 1 blocking finding(s)"),
        "{log}"
    );
    let branch = run["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["log", "-1", "--format=%s", branch]),
        "Add a test"
    );
    let t = repo.task_view(&task);
    assert_eq!(
        t["fields"]["assignee"].as_str().unwrap(),
        format!("human:{}", whoami())
    );
    assert!(t["records"].to_string().contains("needs a person"));
}

#[test]
fn a_fix_round_that_clears_the_findings_makes_the_run_ready() {
    let repo = Repo::new("");
    let task = repo.task("Add a", &["src/**"]);
    let mut script = writes_a();
    script["reviews"] = json!([blocking(), { "findings": [] }]);
    script["fix"] =
        json!([{ "write": "src/test.txt", "content": "t\n" }, { "commit": "Add a test" }]);
    let id = repo.start(
        &task,
        "codex",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "ready");
    assert_eq!(run["round"], 1);
}

fn edit_line(line: usize, text: &str) -> Value {
    let mut lines = ["one", "two", "three"];
    lines[line] = text;
    json!({ "work": [
        { "write": "README.md", "content": format!("{}\n", lines.join("\n")) },
        { "commit": format!("Line {line}: {text}") },
    ] })
}

fn bypass() -> Value {
    json!({ "mode": "bypassPermissions" })
}

#[test]
fn two_finished_runs_touching_one_file_land_in_order() {
    let repo = Repo::new("");
    // Declared files are advisory: two tasks that both declare README.md
    // both start, and the overlap is shown, not refused.
    let held = repo.task("Holds the readme", &["README.md"]);
    let other = repo.task("Wants the readme", &["README.md"]);
    let h = repo.start(&held, "claude", &edit_line(1, "TWO"), &bypass());
    let o = repo.start(&other, "claude", &edit_line(1, "TWO"), &bypass());
    let collisions = repo.call("overseer.collisions", &json!({}))["items"].to_string();
    assert!(collisions.contains(&other), "{collisions}");
    for run in [&h, &o] {
        repo.call("run.stop", &json!({ "run": run }));
        repo.wait_state(run, "stopped");
    }

    // Tasks that declare nothing hold only themselves, so both run; they
    // land one at a time, the second rebased onto the first.
    let (t1, t2) = (repo.task("First", &[]), repo.task("Second", &[]));
    let a = repo.start(&t1, "claude", &edit_line(0, "ONE"), &bypass());
    let b = repo.start(&t2, "codex", &edit_line(2, "THREE"), &bypass());
    repo.wait_state(&a, "ready");
    repo.wait_state(&b, "ready");
    repo.call("run.merge", &json!({ "run": a }));
    repo.call("run.merge", &json!({ "run": b }));
    let ra = repo.wait_state(&a, "landed");
    let rb = repo.wait_state(&b, "landed");
    let subjects = git(&repo.origin, &["log", "--format=%s", "main"]);
    assert_eq!(subjects, "Line 2: THREE\nLine 0: ONE\nfirst");
    let parent = format!("{}^", rb["landed"].as_str().unwrap());
    assert_eq!(
        git(&repo.origin, &["rev-parse", &parent]),
        ra["landed"].as_str().unwrap()
    );
    assert_eq!(
        git(&repo.origin, &["show", "main:README.md"]),
        "ONE\ntwo\nTHREE"
    );
    let landed_a = repo.log_text(&a);
    assert!(landed_a.contains("[merge] landed"), "{landed_a}");
    assert_eq!(
        repo.task_view(&t1)["fields"]["writes"],
        json!(["README.md"]),
        "a task that declared nothing declares what it wrote"
    );
    let records = repo.task_view(&t1)["records"].to_string();
    assert!(
        !records.contains("outside declared writes"),
        "writing undeclared files is never a finding: {records}"
    );
}

#[test]
fn a_run_whose_base_moved_under_it_is_sent_back() {
    let repo = Repo::new("fixLoop:\n  cap: 0\n");
    let t1 = repo.task("First", &["README.md"]);
    let a = repo.start(&t1, "claude", &edit_line(1, "TWO"), &bypass());
    repo.wait_state(&a, "ready");
    // Someone lands the same line on the origin meanwhile.
    git(&repo.dir, &["checkout", "-q", "-b", "other", "main"]);
    std::fs::write(repo.dir.join("README.md"), "one\n2\nthree\n").unwrap();
    git(&repo.dir, &["commit", "-qam", "Someone else"]);
    git(&repo.dir, &["push", "-q", "origin", "other:main"]);
    repo.call("run.merge", &json!({ "run": a }));
    let run = repo.wait_state(&a, "needs-person");
    let why = run["reason"].as_str().unwrap();
    assert!(why.contains("conflicts in README.md"), "{run}");
    let top = git(&repo.origin, &["log", "-1", "--format=%s", "main"]);
    assert_eq!(top, "Someone else");
}
