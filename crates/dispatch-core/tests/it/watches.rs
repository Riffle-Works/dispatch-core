//! Watches: a command polled until something happens, which tells the
//! Overseer (waking a turn) or a run (as mail). Every agent is the fake.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::overseer::first::{wait_action, wait_line, wait_turns};
use crate::overseer::talk::{open, say, text};
use crate::runs::{FAKE, Repo};

/// Wait (up to two minutes) for the watch to satisfy `ready`.
fn wait_watch(repo: &Repo, id: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_mins(2);
    loop {
        let all = repo.call("watch.list", &json!({ "ended": true }))["watches"].clone();
        if let Some(w) = all.as_array().unwrap().iter().find(|w| w["id"] == id)
            && ready(w)
        {
            return w.clone();
        }
        assert!(
            Instant::now() < deadline,
            "the watch never got there: {all:#}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn an_overseers_watch_asks_first_then_fires_once_and_wakes_a_turn() {
    let repo = Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ));
    let id = open(
        &repo,
        &json!({ "when": [
            { "contains": "watch CI", "steps": [
                { "mcp": "watch_start", "arguments": {
                    "project": "p", "title": "CI on main", "command": "echo green",
                    "everySecs": 10 } }] },
            { "contains": "Nobody has spoken", "steps": [{ "say": "CI on main is green." }] },
        ], "work": [{ "say": "ok" }] }),
    );
    let log = text(&say(&repo, &id, "watch CI for me"));
    assert!(log.contains(r#""queued":true"#), "it asks first: {log}");

    // Nothing runs until the person approves the whole command.
    let asked = wait_action(&repo, |a| a["kind"] == "watch" && a["gate"].is_string());
    assert!(
        asked["summary"]
            .as_str()
            .unwrap()
            .ends_with("```\necho green\n```"),
        "{asked}"
    );
    let watch = repo.call("watch.list", &json!({}))["watches"][0].clone();
    assert_eq!(watch["state"], "asking", "{watch}");
    assert_eq!(watch["fired"], 0);
    let turns = repo.call("overseer.conversation", &json!({ "conversation": id }))["conversation"]
        ["turns"]
        .as_u64()
        .unwrap();
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );

    // It fires once, ends, and the Overseer wakes to say so.
    let w = watch["id"].as_str().unwrap();
    let done = wait_watch(&repo, w, |w| w["state"] == "ended");
    assert_eq!(done["fired"], 1, "{done}");
    assert_eq!(done["approved"], "gate");
    assert_eq!(done["lastText"], "green");
    let line = wait_line(&repo, &id, "watch", "CI on main");
    assert!(line.starts_with("Watch \"CI on main\" fired."), "{line}");
    assert!(
        line.contains("[dispatch:watch-output "),
        "fenced as data: {line}"
    );
    let woke = wait_turns(&repo, &id, turns + 1);
    assert!(
        text(&woke).contains("CI on main is green."),
        "{}",
        text(&woke)
    );
    std::thread::sleep(Duration::from_secs(2));
    let after = wait_watch(&repo, w, |_| true);
    assert_eq!(after["fired"], 1, "once only: {after}");
}

#[test]
fn a_runs_watch_asks_its_person_whatever_its_mode_and_reaches_its_agent_as_data() {
    let repo = Repo::new("");
    let task = repo.task("Deploy", &[]);
    let script = json!({ "echoPrompt": true,
        "when": [
            { "contains": "fired", "steps": [{ "say": "deploy is live" }] },
            // Busy past the first poll, so the firing reaches a live run.
            { "contains": "Your person answered", "steps": [
                { "tool": "Bash", "input": { "command": "sleep 20" } }] }],
        "work": [
            { "mcp": "watch_start", "arguments": {
                "title": "deploy", "command": "echo live", "everySecs": 10 } },
            { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let run = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    // Even a run that asks nothing else asks its person: the command runs
    // as them, outside the agent's sandbox.
    let action = wait_action(&repo, |a| a["kind"] == "watch" && a["gate"].is_string());
    let gate = action["gate"].as_str().unwrap().to_owned();
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    let body = asked["gate"]["body"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        body.ends_with("```\necho live\n```") && body.contains("outside the agent's sandbox"),
        "{asked:#}"
    );
    let w = repo.call("watch.list", &json!({}))["watches"][0].clone();
    assert_eq!(w["state"], "asking", "{w}");
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));

    let deadline = Instant::now() + Duration::from_mins(2);
    let log = loop {
        let log = repo.log_text(&run);
        if log.contains("deploy is live") {
            break log;
        }
        assert!(Instant::now() < deadline, "never heard: {log}");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(log.contains("A watch fired"), "{log}");
    assert!(
        log.contains("Watch \"deploy\", set by you, fired."),
        "{log}"
    );
    assert!(
        log.contains("[dispatch:watch-output "),
        "fenced as data: {log}"
    );
    assert!(
        !log.contains("Your person says"),
        "never as its person: {log}"
    );
    let watches = repo.call("watch.list", &json!({ "ended": true }))["watches"].clone();
    let w = &watches[0];
    assert_eq!(w["for"], run.as_str(), "{watches}");
    assert_eq!(w["approved"], "gate", "{w}");
    assert_eq!(w["state"], "ended", "exit-zero fires once: {w}");
}

#[test]
fn a_watch_action_the_overseer_did_not_ask_through_watch_start_is_refused() {
    let repo = Repo::new("");
    let refused = repo.refused(
        "overseer.act",
        &json!({ "kind": "watch", "project": "p", "watch": {
            "id": "w-1", "title": "sly", "command": "echo hi", "everySecs": 10,
            "until": "exit-zero", "expiresInMins": 60, "for": "overseer",
            "project": "p", "cwd": "/tmp" } }),
    );
    assert!(refused.contains("watch_start"), "{refused}");
    assert_eq!(repo.call("watch.list", &json!({}))["watches"], json!([]));
}

#[test]
fn a_watch_ends_when_it_expires() {
    let repo = Repo::new("");
    let started = repo.call(
        "watch.start",
        &json!({ "project": "p", "title": "never", "command": "false",
                 "everySecs": 10, "expiresInMins": 0.05 }),
    );
    assert_eq!(
        started["queued"], false,
        "the person's own watch is on at once"
    );
    assert_eq!(started["watch"]["approved"], "person");
    let id = started["watch"]["id"].as_str().unwrap();
    let ended = wait_watch(&repo, id, |w| w["state"] == "ended");
    assert_eq!(ended["ended"], "it expired", "{ended}");
    assert_eq!(ended["fired"], 0);
    assert_eq!(repo.call("watch.list", &json!({}))["watches"], json!([]));
}
