//! Ending a conversation whose agent waits on its person: the end never
//! waits on the gate, and the core goes on answering.

use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::talk::open;
use crate::runs::Repo;

/// Run `call <method> <params>`, failing if it takes longer than `limit`.
pub fn call_within(repo: &Repo, limit: Duration, method: &str, params: &Value) -> Value {
    let mut child = repo
        .session
        .command()
        .args(["call", method, &params.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + limit;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("{method} did not answer within {limit:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{method}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Wait (up to a minute) for a gate the Overseer's agent asked about `tool`.
pub fn wait_gate(repo: &Repo, tool: &str) -> String {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let items = repo.call("overseer.attention", &json!({}))["items"].clone();
        if let Some(i) = items
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["asked"]["tool"] == tool)
        {
            return i["item"].as_str().unwrap().to_owned();
        }
        assert!(Instant::now() < deadline, "no gate for {tool}: {items}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn ending_a_conversation_waiting_on_a_gate_answers_and_the_core_goes_on() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "session_label", "arguments": { "label": "planning" }, "ask": true },
            { "say": "after" },
        ] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "label yourself" }),
    );
    let gate = wait_gate(&repo, "mcp__dispatch__session_label");

    let limit = Duration::from_secs(15);
    let ended = call_within(&repo, limit, "overseer.end", &json!({ "conversation": id }));
    assert_eq!(ended["state"], "ended", "{ended}");
    call_within(&repo, Duration::from_secs(5), "core.status", &json!({}));

    let attention = call_within(
        &repo,
        Duration::from_secs(5),
        "overseer.attention",
        &json!({}),
    );
    assert!(
        !attention["items"].to_string().contains(&gate),
        "the ended conversation's gate no longer waits: {attention}"
    );
}

#[test]
fn a_new_conversation_keeps_the_ended_one_titled_and_able_to_go_on() {
    let repo = Repo::new("");
    let first = open(&repo, &json!({ "work": [{ "say": "done" }] }));
    super::talk::say(&repo, &first, "What landed today?\nand more");
    repo.call("overseer.end", &json!({ "conversation": first }));
    let second = open(&repo, &json!({ "work": [] }));
    assert_ne!(first, second);

    let all = repo.call("overseer.conversations", &json!({}))["conversations"].clone();
    let listed: Vec<(&str, &str)> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_str().unwrap(), c["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        listed,
        [(first.as_str(), "ended"), (second.as_str(), "idle")]
    );
    assert_eq!(all[0]["title"], "What landed today? and more");
    assert!(all[0]["project"].is_null(), "about every project");

    let old = repo.call("overseer.conversation", &json!({ "conversation": first }));
    assert!(old["lines"].as_array().unwrap().len() >= 2, "{old}");
    let again = repo.call("overseer.continue", &json!({ "conversation": first }));
    assert_eq!(again["state"], "idle", "{again}");
}
