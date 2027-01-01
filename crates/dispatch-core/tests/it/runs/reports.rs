//! What a run's host reports, as clients hear it: a line of the log goes
//! out by itself, and the whole run only when something about it changed.

use std::io::BufRead;

use serde_json::{Value, json};

use super::Repo;

/// Start a run of `work` and answer its id and every `run.*` event about it,
/// in order, until its agent is done.
fn heard(work: &Value) -> (Repo, String, Vec<Value>) {
    let repo = Repo::new("");
    let task = repo.task("Talk", &[]);
    let (mut reader, mut writer) = repo.session.operator_socket();
    let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "events.subscribe",
                      "params": { "snapshot": false } });
    std::io::Write::write_all(&mut writer, format!("{req}\n").as_bytes()).unwrap();
    let script = json!({ "work": work });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    let mut events = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let msg: Value = serde_json::from_str(&line).unwrap();
        let event = &msg["params"];
        let ours = event["run"] == id.as_str() || event["run"]["id"] == id.as_str();
        if msg["method"] != "event" || !ours {
            continue;
        }
        events.push(event.clone());
        // The first change with no phase after one with: its agent is done.
        let changed = event["type"] == "run.changed";
        if changed && event["run"]["session"].is_string() && event["run"]["phase"].is_null() {
            return (repo, id, events);
        }
    }
}

fn place(events: &[Value], text: &str) -> usize {
    events
        .iter()
        .position(|e| e["entry"]["text"] == text)
        .unwrap_or_else(|| panic!("no entry `{text}` in {events:#?}"))
}

#[test]
fn a_line_of_the_log_does_not_send_the_whole_run_again() {
    let says: Vec<Value> = (0..20)
        .map(|n| json!({ "say": format!("line {n}") }))
        .collect();
    let (_repo, _id, events) = heard(&json!(says));
    let (first, last) = (place(&events, "line 1"), place(&events, "line 19"));
    let between = &events[first..=last];
    let lines: Vec<&str> = between
        .iter()
        // Dispatch's own word that the agent is done may come among them.
        .filter(|e| e["entry"]["kind"] != "system")
        .filter_map(|e| e["entry"]["text"].as_str())
        .collect();
    let all: Vec<String> = (1..20).map(|n| format!("line {n}")).collect();
    assert_eq!(lines, all, "each line, in order, once");
    // On a slow machine its time is brought up to date now and then.
    let runs = between.iter().filter(|e| e["type"] == "run.changed");
    assert!(runs.count() < 5, "{between:#?}");
    let working = events[..first]
        .iter()
        .any(|e| e["type"] == "run.changed" && e["run"]["state"] == "working");
    assert!(working, "its first word is a change: {events:#?}");
}

#[test]
fn a_report_with_a_line_and_a_change_sends_and_keeps_the_change() {
    let work = json!([
        { "say": "on it" },
        { "core": "run.report", "params": {
            "entries": [{ "key": "k1", "kind": "assistant", "text": "mixed" }], "tokens": 777 } },
        { "say": "after" },
    ]);
    let (repo, id, events) = heard(&work);
    let mixed = place(&events, "mixed");
    let next = events[mixed..]
        .iter()
        .find(|e| e["type"] == "run.changed")
        .unwrap();
    assert_eq!(next["run"]["tokens"], 777, "{next}");
    assert_eq!(next["run"]["state"], "working", "{next}");
    assert!(next["run"]["writes"].is_array(), "the run is sent whole");
    let after = place(&events, "after");
    assert!(
        events[mixed..after]
            .iter()
            .any(|e| e["run"]["tokens"] == 777),
        "with its line, not later: {events:#?}"
    );
    assert_eq!(repo.run(&id)["tokens"], 777);
}
