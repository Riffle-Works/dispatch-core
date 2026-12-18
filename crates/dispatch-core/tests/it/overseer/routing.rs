//! What waits goes to the nearest manager first: a run's question to its
//! milestone's manager, else its board project's, else its workspace's;
//! up the chain when a manager passes it on or its container closes; and
//! straight to the person when the policy says they decide it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::first::wait_line;
use super::talk::text;
use crate::runs::{FAKE, Repo};

/// A project whose `claude` is the fake.
fn repo() -> Repo {
    Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ))
}

fn script_file(repo: &Repo, name: &str) -> PathBuf {
    repo.session
        .home
        .path()
        .join(format!("manager-{name}.json"))
}

/// Open a manager at `scope` (Main when `None`) playing `script`, from a
/// script file of its own, so its script can be rewritten later.
fn manager(repo: &Repo, name: &str, scope: Option<&Value>, script: &Value) -> String {
    let file = script_file(repo, name);
    std::fs::write(&file, script.to_string()).unwrap();
    let mut params = json!({ "agent": "claude", "program": FAKE,
                             "env": { "DISPATCH_FAKE_SCRIPT": file } });
    if let Some(scope) = scope {
        params["scope"] = scope.clone();
    }
    repo.call("overseer.open", &params)["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn quiet() -> Value {
    json!({ "work": [{ "say": "noted" }] })
}

fn container(repo: &Repo, title: &str, kind: &str, parent: Option<&str>) -> String {
    let mut params = json!({ "project": "p", "title": title, "kind": kind });
    if let Some(parent) = parent {
        params["parent"] = json!(parent);
    }
    repo.call("task.create", &params)["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn level(kind: &str, id: &str) -> Value {
    json!({ "level": kind, "task": { "project": "p", "id": id } })
}

/// A task under `parent` (none: loose on the board).
fn task_under(repo: &Repo, title: &str, parent: Option<&str>) -> String {
    let mut params = json!({ "project": "p", "title": title, "writes": ["made.txt"],
                             "body": "## Description\n\nDo the thing.\n" });
    if let Some(parent) = parent {
        params["parent"] = json!(parent);
    }
    repo.call("task.create", &params)["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Start a run of `task` that asks its person a blocking question.
fn ask_a_question(repo: &Repo, task: &str) -> String {
    let me = format!(
        "human:{}",
        std::env::var("USER").unwrap_or_default().to_lowercase()
    );
    let script = json!({ "work": [
        { "mcp": "msg_send", "arguments": {
            "to": [me], "kind": "question", "blocking": true, "body": "Which cache?" } },
        { "commit": "Nothing" },
    ] });
    repo.start(task, "claude", &script, &json!({}))
}

/// Wait (up to a minute) for the attention item of `kind` on `run` that
/// `ready` accepts.
fn wait_item(repo: &Repo, run: &str, kind: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let items = repo.call("overseer.attention", &json!({}))["items"].clone();
        let found = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == kind && i["run"] == run && ready(i))
            .cloned();
        if let Some(i) = found {
            return i;
        }
        assert!(Instant::now() < deadline, "not yet: {items:#}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn reports(repo: &Repo, conversation: &str) -> Vec<String> {
    let t = repo.call(
        "overseer.conversation",
        &json!({ "conversation": conversation }),
    );
    t["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["role"] == "report")
        .filter_map(|l| l["text"].as_str().map(str::to_owned))
        .collect()
}

fn key_of(repo: &Repo, id: &str) -> String {
    repo.call("task.get", &json!({ "project": "p", "id": id }))["key"]
        .as_str()
        .unwrap_or(id)
        .to_owned()
}

#[test]
fn a_runs_question_wakes_its_milestone_manager_not_main() {
    let repo = repo();
    let main = manager(&repo, "main", None, &quiet());
    let m = container(&repo, "Ship it", "milestone", None);
    let mine = manager(&repo, "m", Some(&level("milestone", &m)), &quiet());
    let task = task_under(&repo, "Ask", Some(&m));
    let run = ask_a_question(&repo, &task);
    wait_line(&repo, &mine, "report", "asks you something");
    let item = wait_item(&repo, &run, "question", |_| true);
    assert_eq!(item["level"], "milestone", "{item}");
    assert_eq!(item["via"], json!([]), "{item}");
    assert!(
        reports(&repo, &main).is_empty(),
        "Main is not told what its milestone's manager has"
    );
}

#[test]
fn a_task_without_milestone_or_board_project_goes_to_its_workspace_manager() {
    let repo = repo();
    let main = manager(&repo, "main", None, &quiet());
    let ws = manager(
        &repo,
        "ws",
        Some(&json!({ "level": "workspace", "project": "p" })),
        &quiet(),
    );
    let task = task_under(&repo, "Ask", None);
    let run = ask_a_question(&repo, &task);
    wait_line(&repo, &ws, "report", "asks you something");
    let item = wait_item(&repo, &run, "question", |_| true);
    assert_eq!(item["level"], "workspace", "{item}");
    assert_eq!(reports(&repo, &main), Vec::<String>::new());
}

#[test]
fn a_question_the_milestone_manager_escalates_reaches_the_board_project_manager() {
    let repo = repo();
    let bp = container(&repo, "Web", "project", None);
    let m = container(&repo, "Ship it", "milestone", Some(&bp));
    repo.call(
        "overseer.chain",
        &json!({ "scope": level("milestone", &m) }),
    );
    let up = manager(&repo, "bp", Some(&level("board-project", &bp)), &quiet());
    let mine = manager(&repo, "m", Some(&level("milestone", &m)), &quiet());
    let task = task_under(&repo, "Ask", Some(&m));
    let run = ask_a_question(&repo, &task);
    wait_line(&repo, &mine, "report", "asks you something");
    assert!(reports(&repo, &up).is_empty(), "the nearest manager first");
    let item = wait_item(&repo, &run, "question", |_| true);
    let id = item["item"].as_str().unwrap();

    // Its manager cannot decide it: it passes the item up.
    let pass = json!({ "when": [
        { "contains": "go-up", "steps": [{ "mcp": "overseer_ask", "arguments":
            { "scope": level("board-project", &bp), "item": id,
              "text": "Not mine to decide.", "wait": false } }] },
    ], "work": [{ "say": "ok" }] });
    std::fs::write(script_file(&repo, "m"), pass.to_string()).unwrap();
    let said = text(&super::talk::say(&repo, &mine, "go-up"));
    assert!(said.contains(r#""pending":true"#), "{said}");

    wait_line(&repo, &up, "report", "asks you something");
    let item = wait_item(&repo, &run, "question", |i| i["level"] == "board-project");
    assert_eq!(
        item["via"],
        json!([format!("the milestone {}", key_of(&repo, &m))]),
        "{item}"
    );
    // It waits on the board project's manager now, not on the milestone's.
    let refused = |t: &str| t.matches("does not wait on you").count();
    assert_eq!(refused(&said), 0, "{said}");
    let again = text(&super::talk::say(&repo, &mine, "go-up again"));
    assert_eq!(refused(&again), 1, "{again}");
}

#[test]
fn an_ask_kind_goes_straight_to_the_person_with_its_via() {
    let repo = repo();
    repo.call(
        "policy.set",
        &json!({ "kind": "permission", "mode": "ask" }),
    );
    let m = container(&repo, "Ship it", "milestone", None);
    let mine = manager(&repo, "m", Some(&level("milestone", &m)), &quiet());
    let task = task_under(&repo, "Use a tool", Some(&m));
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "ls" }, "ask": true },
        { "commit": "Nothing" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    let gate = wait_item(&repo, &run, "gate", |_| true);
    assert_eq!(gate["level"], "person", "{gate}");
    assert_eq!(
        gate["via"],
        json!([format!("the milestone {}", key_of(&repo, &m))]),
        "it names the manager it came from: {gate}"
    );
    // Past a few sweeps, its manager was never told.
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        reports(&repo, &mine).iter().all(|r| !r.contains("gate")),
        "{:?}",
        reports(&repo, &mine)
    );
    repo.call(
        "gate.answer",
        &json!({ "gate": gate["item"], "choice": "deny" }),
    );
}

#[test]
fn closing_a_milestone_moves_its_open_items_up() {
    let repo = repo();
    let ws = manager(
        &repo,
        "ws",
        Some(&json!({ "level": "workspace", "project": "p" })),
        &quiet(),
    );
    let m = container(&repo, "Ship it", "milestone", None);
    let mine = manager(&repo, "m", Some(&level("milestone", &m)), &quiet());
    let task = task_under(&repo, "Ask", Some(&m));
    let run = ask_a_question(&repo, &task);
    wait_line(&repo, &mine, "report", "asks you something");
    assert_eq!(reports(&repo, &ws), Vec::<String>::new());

    repo.call(
        "task.set",
        &json!({ "project": "p", "id": m, "status": "Done" }),
    );
    wait_line(&repo, &ws, "report", "asks you something");
    let item = wait_item(&repo, &run, "question", |i| i["level"] == "workspace");
    assert_eq!(
        item["via"],
        json!([]),
        "a closed container passed nothing on"
    );
}
