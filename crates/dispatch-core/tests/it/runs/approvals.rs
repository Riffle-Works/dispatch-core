//! Steps 7, 8 and 10: a tool call that needs a person parks as a gate and
//! survives a core restart; writes outside the declared files are held; the
//! run's log can be followed late.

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
    let run = repo.run(&id);
    assert_eq!(run["state"], "working");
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
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));

    let run = repo.wait_state(&id, "ready");
    let branch = run["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["show", &format!("{branch}:made.txt")]),
        "made"
    );
    let log = repo.log_text(&id);
    assert!(log.contains("asked a person"), "{log}");
    assert!(log.contains("a person answered approve"), "{log}");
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
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "deny" }));
    // The write outside `made.txt` is a scope question.
    let second = repo.wait_run(&id, |r| {
        let s = repo.call("session.get", &json!({ "session": r["session"] }));
        s["waitingOn"].is_string() && s["waitingOn"] != gate.as_str()
    });
    let scope = repo.call("session.get", &json!({ "session": second["session"] }));
    let scope = repo.call("gate.get", &json!({ "gate": scope["waitingOn"] }));
    assert_eq!(scope["gate"]["data"]["type"], "scope", "{scope}");
    repo.call(
        "gate.answer",
        &json!({ "gate": scope["gate"]["id"], "choice": "deny" }),
    );
    let run = repo.wait_run(&id, |r| r["state"] != "working");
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
fn a_write_outside_the_declared_files_is_held_until_granted() {
    let repo = Repo::new("");
    let task = repo.task("Edit src", &["src/**"]);
    let script = json!({ "work": [
        { "write": "README.md", "content": "rewritten\n" },
        { "commit": "Touch the readme" },
    ] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let gate = repo.wait_gate(&id);
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    assert_eq!(asked["gate"]["data"]["type"], "scope");
    assert_eq!(asked["gate"]["data"]["paths"], json!(["README.md"]));
    let wt = repo.run(&id)["worktree"]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        std::fs::read_to_string(Path::new(&wt).join("README.md")).unwrap(),
        "one\ntwo\nthree\n",
        "the write was made before anyone granted it"
    );
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "grant" }));
    let run = repo.wait_state(&id, "ready");
    assert_eq!(run["writes"], json!(["src/**", "README.md"]));
    assert_eq!(
        std::fs::read_to_string(Path::new(&wt).join("README.md")).unwrap(),
        "rewritten\n"
    );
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
