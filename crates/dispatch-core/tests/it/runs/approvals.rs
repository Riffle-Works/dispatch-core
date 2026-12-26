//! Steps 7, 8 and 10: a tool call that needs a person parks as a gate and
//! survives a core restart; writes outside the declared files proceed and
//! are recorded on the task; the run's log can be followed late.

use std::io::{BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use super::{Repo, git};

fn asks_for_bash() -> Value {
    json!({
        "work": [
            { "say": "I need to run a command." },
            { "tool": "Bash", "input": { "command": "echo made > made.txt" }, "ask": true },
            { "commit": "Run the command" },
        ],
    })
}

#[test]
fn a_parked_claude_call_survives_a_core_restart_and_is_still_answerable() {
    let repo = Repo::new("");
    let task = repo.task("Run a command", &["made.txt"]);
    let id = repo.start(&task, "claude", &asks_for_bash(), &json!({}));
    let gate = repo.wait_gate(&id);
    // The run says it waits on its person, and a held wait returns on it.
    let run = repo.wait_run(&id, |r| r["waitingOn"] == json!([gate]));
    assert_eq!(run["state"], "working");
    let at = std::time::Instant::now();
    let outcome = repo.call("run.outcome", &json!({ "run": id, "waitMs": 50_000 }));
    assert!(at.elapsed().as_secs() < 20, "the wait was not held");
    assert_eq!(outcome["waitingOn"], json!([gate]), "{outcome}");
    let session = repo.call("session.get", &json!({ "session": run["session"] }));
    assert_eq!(session["state"], "blocked", "{session}");
    let wt = run["worktree"]["path"].as_str().unwrap().to_owned();
    assert!(
        !Path::new(&wt).join("made.txt").exists(),
        "ran before it was approved"
    );

    let stopped = repo.session.run(&["core", "stop"]);
    assert!(stopped.status.success());
    // The next call starts a new core; the gate and the run are still there.
    let still = repo.call("gate.get", &json!({ "gate": gate }));
    assert!(still["answer"].is_null());
    let followed = repo.run(&id)["session"].clone();
    assert_eq!(followed, run["session"], "the same host, followed again");
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));

    let run = repo.wait_state(&id, "ready");
    assert_eq!(run["waitingOn"], json!([]), "answered: {run}");
    let branch = run["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["show", &format!("{branch}:made.txt")]),
        "made"
    );
    let log = repo.log_text(&id);
    assert!(log.contains("asked a person"), "{log}");
    assert!(log.contains("a person answered approve"), "{log}");
    assert!(!log.contains("Dispatch restarted"), "never resumed: {log}");
}

#[test]
fn a_run_whose_terminal_ends_mid_turn_fails_and_gives_its_task_back() {
    // Its host died (a core killed hard took it down) while the agent
    // waited on a person: the run said it failed but kept the task, and a
    // new run on it was refused.
    let repo = Repo::new("");
    let task = repo.task("Run a command", &["made.txt"]);
    let id = repo.start(&task, "claude", &asks_for_bash(), &json!({}));
    repo.wait_gate(&id);
    let terminal = repo.run(&id)["session"].as_str().unwrap().to_owned();
    repo.call("terminal.kill", &json!({ "terminal": terminal }));
    let run = repo.wait_state(&id, "failed");
    assert!(
        run["reason"].as_str().unwrap().contains("terminal ended"),
        "{run}"
    );
    super::talk::assert_task_given_back(&repo, &task);
}

#[test]
fn a_codex_approval_is_a_gate_and_a_denial_reaches_the_agent() {
    let repo = Repo::new("");
    let task = repo.task("Run a command", &["made.txt"]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "echo made > made.txt" }, "ask": true },
        { "write": "other.txt", "content": "x\n", "ask": true },
        { "commit": "Work" },
    ] });
    let id = repo.start(&task, "codex", &script, &json!({}));
    let gate = repo.wait_gate(&id);
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    assert_eq!(asked["gate"]["data"]["type"], "tool-approval");
    assert_eq!(asked["gate"]["data"]["tool"], "codex.commandExecution");
    let open = |gate: &str| {
        repo.call("overseer.attention", &json!({}))["gates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["id"] == gate)
    };
    assert!(open(&gate), "an unanswered gate needs a person");
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "deny" }));
    assert!(!open(&gate), "an answered gate is no longer open");
    // The write outside `made.txt` is asked about only because the run is
    // in manual mode: it is a tool approval, never a scope question.
    let second = repo.wait_run(&id, |r| {
        let s = repo.call("session.get", &json!({ "session": r["session"] }));
        s["waitingOn"].is_string() && s["waitingOn"] != gate.as_str()
    });
    let asked = repo.call("session.get", &json!({ "session": second["session"] }));
    let asked = repo.call("gate.get", &json!({ "gate": asked["waitingOn"] }));
    assert_eq!(asked["gate"]["data"]["type"], "tool-approval", "{asked}");
    assert_eq!(asked["gate"]["data"]["tool"], "codex.fileChange");
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"]["id"], "choice": "deny" }),
    );
    let run = repo.wait_run(&id, |r| {
        !matches!(r["state"].as_str(), Some("starting" | "working"))
    });
    let wt = run["worktree"]["path"].as_str().unwrap();
    assert!(
        !Path::new(wt).join("made.txt").exists(),
        "a denied command ran"
    );
    assert!(
        !Path::new(wt).join("other.txt").exists(),
        "a denied write was made"
    );
}

#[test]
fn a_write_outside_the_declared_files_proceeds_and_is_recorded_on_the_task() {
    let repo = Repo::new("");
    let script = json!({ "work": [
        { "write": "README.md", "content": "rewritten\n" },
        { "commit": "Touch the readme" },
    ] });
    // Claude's hook sees the write as it happens; Codex's run is recorded
    // once its diff is known.
    for agent in ["claude", "codex"] {
        let task = repo.task("Edit src", &["src/**"]);
        let id = repo.start(
            &task,
            agent,
            &script,
            &json!({ "mode": "bypassPermissions" }),
        );
        let run = repo.wait_state(&id, "ready");
        assert_eq!(run["writes"], json!(["src/**", "README.md"]), "{agent}");
        let wt = run["worktree"]["path"].as_str().unwrap();
        assert_eq!(
            std::fs::read_to_string(Path::new(wt).join("README.md")).unwrap(),
            "rewritten\n",
            "{agent}: the write was made without asking anyone"
        );
        let view = repo.task_view(&task);
        assert_eq!(
            view["fields"]["writes"],
            json!(["src/**", "README.md"]),
            "{agent}: the task declares what the run wrote"
        );
        assert!(
            !view["records"].to_string().contains("declared"),
            "{agent}: no finding, so no fix round: {}",
            view["records"]
        );
        assert_eq!(run["round"], 0, "{agent}");
        let gates = repo.call("overseer.attention", &json!({}))["gates"].clone();
        assert_eq!(gates, json!([]), "{agent}: nobody was asked");
        assert!(
            repo.log_text(&id).contains("also wrote README.md"),
            "{agent}"
        );
    }
}

#[test]
fn a_late_follower_gets_the_log_from_the_start_then_live() {
    let repo = Repo::new("");
    let task = repo.task("Talk", &["src/**"]);
    let script = json!({ "work": [
        { "say": "first" },
        { "say": "second", "sleepMs": 1500 },
        { "write": "src/x.txt", "content": "x\n" },
        { "commit": "x" },
    ] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_run(&id, |_| repo.log_text(&id).contains("first"));
    let (mut reader, mut writer) = repo.session.operator_socket();
    let req = json!({ "jsonrpc": "2.0", "id": 7, "method": "run.log", "params": { "run": id } });
    writeln!(writer, "{req}").unwrap();
    let mut seen: Vec<Value> = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let msg: Value = serde_json::from_str(&line).unwrap();
        if msg["id"] == 7 {
            seen.extend(msg["result"]["entries"].as_array().unwrap().iter().cloned());
            assert!(
                !seen.iter().any(|e| e["text"] == "second"),
                "too late to test live"
            );
        } else if msg["method"] == "run.entry" {
            seen.push(msg["params"]["entry"].clone());
            if msg["params"]["entry"]["text"] == "second" {
                break;
            }
        }
    }
    let numbers: Vec<u64> = seen.iter().map(|e| e["n"].as_u64().unwrap()).collect();
    let expected: Vec<u64> = (1..=numbers.len() as u64).collect();
    assert_eq!(numbers, expected, "from the start, in order, none twice");
    assert!(seen.iter().any(|e| e["text"] == "first"));
}

/// A run's own Dispatch calls never ask, even in manual mode: the core
/// already scopes them to its session and project. Only their exact names
/// count, and a tool that could reach beyond the run (a message to anyone
/// but its person, joining a channel) still follows the run's mode.
#[test]
fn a_runs_own_dispatch_tools_never_ask_while_bash_and_near_misses_do() {
    let repo = Repo::new("");
    let task = repo.task("Look around", &["made.txt"]);
    let me = format!(
        "human:{}",
        std::env::var("USER").unwrap_or_default().to_lowercase()
    );
    let mut work: Vec<Value> = ["run_list", "task_get", "inbox_read", "whoami"]
        .map(|t| json!({ "mcp": t, "arguments": {}, "ask": true }))
        .to_vec();
    work.push(json!({ "mcp": "task_comment", "arguments": { "text": "looking" }, "ask": true }));
    work.push(json!({ "mcp": "msg_send", "ask": true,
        "arguments": { "to": [me], "body": "for my person" } }));
    // These ask, in this order.
    let asking = [
        (
            "msg_send",
            json!({ "to": ["agent:someone/else"], "body": "psst" }),
        ),
        ("channel_join", json!({ "channel": "all" })),
    ];
    for (tool, arguments) in &asking {
        work.push(json!({ "mcp": tool, "arguments": arguments, "ask": true }));
    }
    for tool in [
        "mcp__dispatch__run_list_x",
        "mcp__dispatchx__run_list",
        "Bash",
    ] {
        work.push(json!({ "tool": tool, "input": { "command": "ls" }, "ask": true }));
    }
    work.push(json!({ "mcp": "gate_ask", "ask": true, "arguments": {
        "type": "wake", "body": "Wake t-2?", "data": { "target": "t-2", "message": "go" } } }));
    work.push(json!({ "commit": "Nothing" }));
    let id = repo.start(&task, "claude", &json!({ "work": work }), &json!({}));
    for asked in [
        "mcp__dispatch__msg_send",
        "mcp__dispatch__channel_join",
        "mcp__dispatch__run_list_x",
        "mcp__dispatchx__run_list",
        "Bash",
    ] {
        let run = repo.wait_run(&id, |r| {
            let s = repo.call("session.get", &json!({ "session": r["session"] }));
            s["waitingOn"].as_str().is_some_and(|g| {
                repo.call("gate.get", &json!({ "gate": g }))["gate"]["data"]["tool"] == asked
            })
        });
        let gate = repo.call("session.get", &json!({ "session": run["session"] }))["waitingOn"]
            .as_str()
            .unwrap()
            .to_owned();
        repo.call("gate.answer", &json!({ "gate": gate, "choice": "deny" }));
    }
    repo.wait_run(&id, |r| {
        !matches!(r["state"].as_str(), Some("starting" | "working"))
    });
    let log = repo.log_text(&id);
    for tool in [
        "run_list",
        "task_get",
        "inbox_read",
        "whoami",
        "task_comment",
        "gate_ask",
    ] {
        assert!(log.contains(&format!("{tool} said:")), "{tool}: {log}");
        assert!(!log.contains(&format!("{tool} was refused")), "{log}");
    }
    assert_eq!(
        log.matches("msg_send said:").count(),
        1,
        "to its person: {log}"
    );
    assert_eq!(
        log.matches("msg_send was refused").count(),
        1,
        "to another: {log}"
    );
    assert!(log.contains("channel_join was refused"), "{log}");
    let asked = log.lines().filter(|l| l.contains("asked a person")).count();
    assert_eq!(asked, 5, "only the five that are not its own: {log}");
    let comments = repo.task_view(&task)["records"].to_string();
    assert!(
        comments.contains("looking"),
        "the comment landed: {comments}"
    );
}

/// What a real agent sent: `task_comment` with `body` (it takes `text`).
/// The core refuses it and says which fields it takes, so the person is
/// never asked about it; a well-formed comment on another task still asks.
#[test]
fn a_malformed_comment_reaches_the_core_unasked_and_is_told_the_right_fields() {
    let repo = Repo::new("");
    let task = repo.task("Comment", &["made.txt"]);
    let other = repo.task("Someone else's", &[]);
    let work = json!({ "work": [
        { "mcp": "task_comment", "ask": true, "arguments": { "id": task, "body": "looking" } },
        { "mcp": "task_comment", "ask": true, "arguments": { "task": task, "body": "looking" } },
        { "mcp": "task_comment", "ask": true, "arguments": { "id": other, "text": "psst" } },
        { "commit": "Nothing" },
    ] });
    let id = repo.start(&task, "claude", &work, &json!({}));
    let gate = repo.wait_gate(&id);
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    assert_eq!(
        asked["gate"]["data"]["input"]["id"],
        other.as_str(),
        "{asked}"
    );
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "deny" }));
    repo.wait_run(&id, |r| {
        !matches!(r["state"].as_str(), Some("starting" | "working"))
    });
    let log = repo.log_text(&id);
    assert_eq!(
        log.lines().filter(|l| l.contains("asked a person")).count(),
        1,
        "only the comment on another task: {log}"
    );
    let refusals: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("task_comment said:") && l.contains("unknown field"))
        .collect();
    assert_eq!(refusals.len(), 2, "{log}");
    for r in refusals {
        assert!(r.contains("`text`"), "the agent is told the field: {r}");
    }
    assert!(
        !repo.task_view(&task)["records"]
            .to_string()
            .contains("looking")
    );
}

#[test]
fn removing_a_runs_live_session_needs_force_and_stops_the_run_first() {
    let repo = Repo::new("");
    let task = repo.task("Run a command", &["made.txt"]);
    let id = repo.start(&task, "claude", &asks_for_bash(), &json!({}));
    repo.wait_gate(&id);
    let session = repo.run(&id)["session"].as_str().unwrap().to_owned();

    let err = repo.refused("session.remove", &json!({ "session": session }));
    assert!(err.contains("still live"), "{err}");
    assert_ne!(repo.run(&id)["state"], "stopped", "refused means untouched");

    let removed = repo.call(
        "session.remove",
        &json!({ "session": session, "force": true }),
    );
    assert_eq!(removed["stopped"], "run", "{removed}");
    assert_eq!(removed["run"], id.as_str());
    assert_eq!(
        repo.run(&id)["state"],
        "stopped",
        "as the stop button leaves it"
    );
    let listed = repo.call("session.list", &json!({ "ended": true }));
    assert!(
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["id"] != session.as_str()),
        "{listed}"
    );
    super::talk::assert_task_given_back(&repo, &task);
}
