//! Steps 4 to 6 and 9: each kind of agent runs a task through its checks,
//! the security pass (on by default) and a review (asked for by `review:
//! true`), and caps only warn.

use serde_json::json;

use super::{Repo, git};

/// A project that wants every run reviewed.
const REVIEWED: &str = "review: true\n";

fn work() -> serde_json::Value {
    json!({
        "work": [
            { "say": "Adding the file." },
            { "write": "src/a.txt", "content": "hello\n" },
            { "commit": "Add a.txt" },
        ],
        "cost": 0.25,
        "turns": 3,
    })
}

/// A run that worked: its branch holds the commit, the log the transcript.
fn check_worked(repo: &Repo, run: &serde_json::Value) {
    let id = run["id"].as_str().unwrap();
    let branch = run["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["log", "-1", "--format=%s", branch]),
        "Add a.txt"
    );
    let log = repo.log_text(id);
    assert!(log.contains("[assistant] Adding the file."), "{log}");
    assert!(
        log.contains("[review] review round 0: 0 finding(s)"),
        "{log}"
    );
    assert!(
        log.contains("[security] security round 0: 0 finding(s), 0 high or critical"),
        "{log}"
    );
}

#[test]
fn a_fake_claude_completes_a_run_end_to_end() {
    let repo = Repo::new(REVIEWED);
    let task = repo.task("Add a file", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &work(),
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "ready");
    check_worked(&repo, &run);
    let log = repo.log_text(&id);
    assert!(log.contains("[tool] Write"), "{log}");
    assert!(
        run["agentSession"]
            .as_str()
            .unwrap()
            .starts_with("fake-session-")
    );
    // The work phase, the security pass and the review each cost 0.25.
    assert!(
        (run["costUsd"].as_f64().unwrap() - 0.75).abs() < 1e-9,
        "{run}"
    );
    assert_eq!(run["turns"], 9);
}

#[test]
fn a_fake_codex_completes_a_run_end_to_end() {
    let repo = Repo::new(REVIEWED);
    let task = repo.task("Add a file", &["src/**"]);
    let id = repo.start(
        &task,
        "codex",
        &work(),
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "ready");
    check_worked(&repo, &run);
    assert!(run["agentSession"].as_str().unwrap().starts_with("th-"));
    // The work, the security pass and the review: 1000 each.
    assert_eq!(run["tokens"], 3000, "{run}");
    assert_eq!(run["costUsd"], 0.0, "Codex reports no dollars");
}

#[test]
fn a_one_shot_agent_runs_but_refuses_a_mode_that_needs_a_person() {
    let repo = Repo::new(REVIEWED);
    let task = repo.task("Add a file", &["src/**"]);
    let err = repo.refused(
        "run.start",
        &json!({ "project": "p", "task": task, "agent": "gemini", "mode": "manual" }),
    );
    assert!(err.contains("cannot stop at a tool call"), "{err}");
    let id = repo.start(&task, "gemini", &work(), &json!({}));
    let run = repo.wait_state(&id, "ready");
    check_worked(&repo, &run);
    assert_eq!(run["mode"], "bypassPermissions");
}

#[test]
fn a_run_past_its_spend_cap_keeps_going_and_the_task_is_told_once() {
    let repo = Repo::new(REVIEWED);
    let task = repo.task("Add a file", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &work(),
        &json!({ "mode": "bypassPermissions", "maxUsd": 0.1 }),
    );
    // Its work and its review both report spend past the cap.
    let run = repo.wait_state(&id, "ready");
    check_worked(&repo, &run);
    assert!(
        run["reason"]
            .as_str()
            .unwrap()
            .contains("no GitHub connection"),
        "only that it has no pull request: {run}"
    );
    let connect = format!(
        "`dispatch-core integrate connect --project {} --provider github`",
        run["project"].as_str().unwrap()
    );
    assert!(run["reason"].as_str().unwrap().contains(&connect), "{run}");
    let said: Vec<String> = repo.task_view(&task)["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["entry"].to_string())
        .filter(|e| e.contains("spend warning"))
        .collect();
    assert_eq!(said.len(), 1, "one notice: {said:?}");
    assert!(said[0].contains("$0.25, past its $0.10"), "{}", said[0]);
}

#[test]
fn a_run_whose_agent_is_signed_out_says_to_sign_it_in_again() {
    let repo = Repo::new("");
    let task = repo.task("Add a file", &["src/**"]);
    let script = json!({ "fail": "workspace routing discovery unauthorized (401)", "work": [] });
    let id = repo.start(
        &task,
        "codex",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "failed");
    let why = run["reason"].as_str().unwrap();
    assert!(
        why.contains("needs signing in again") && why.contains("codex logout && codex login"),
        "{why}"
    );
}

#[test]
fn a_session_changes_only_the_tasks_it_holds() {
    let repo = Repo::new("");
    let task = repo.task("Someone's task", &[]);
    // A hand-driven session reaches the project its folder is in.
    let (terminal, token) = repo.session.token_terminal_in(Some(&repo.dir));
    let as_session = |method: &str, params: &serde_json::Value| {
        repo.session
            .run_as(&token, &["call", method, &params.to_string()])
    };
    let read = as_session("task.get", &json!({ "project": "p", "id": task }));
    assert!(read.status.success(), "a session reads the board");
    let commented = as_session(
        "task.comment",
        &json!({ "project": "p", "id": task, "text": "a note" }),
    );
    assert!(commented.status.success(), "and comments on any task");
    let set = as_session(
        "task.set",
        &json!({ "project": "p", "id": task, "title": "mine" }),
    );
    let err = String::from_utf8_lossy(&set.stderr);
    assert!(err.contains("may change only a task it holds"), "{err}");
    let other = as_session(
        "task.claim",
        &json!({ "project": "p", "id": task, "holder": "someone" }),
    );
    assert!(String::from_utf8_lossy(&other.stderr).contains("only as itself"));
    let claimed = as_session(
        "task.claim",
        &json!({ "project": "p", "id": task, "holder": terminal }),
    );
    assert!(
        claimed.status.success(),
        "{}",
        String::from_utf8_lossy(&claimed.stderr)
    );
    let set = as_session(
        "task.set",
        &json!({ "project": "p", "id": task, "title": "mine" }),
    );
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let t = repo.task_view(&task);
    assert_eq!(t["fields"]["title"], "mine");
    assert!(t["revs"].is_object());
    let comment = &t["records"][0];
    assert_eq!(comment["actor"], format!("agent:{}/{terminal}", whoami()));
}

fn whoami() -> String {
    std::env::var("USER").unwrap_or_default().to_lowercase()
}
