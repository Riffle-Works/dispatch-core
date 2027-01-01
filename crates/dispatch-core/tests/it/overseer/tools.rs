//! What the Overseer knows and may touch: this core's projects, its own
//! Dispatch tools, and code inside a project's folder, read only.

use std::time::{Duration, Instant};
use terminals::platform::Canonical as _;

use serde_json::{Value, json};

use super::talk::{open, say, text, wait_quiet};
use crate::runs::Repo;

/// Wait (up to a minute) for the item in Needs you that `pick` finds.
pub(super) fn wait_item(repo: &Repo, pick: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let items = repo.call("overseer.attention", &json!({}))["items"].clone();
        if let Some(i) = items.as_array().unwrap().iter().find(|i| pick(i)) {
            return i.clone();
        }
        assert!(Instant::now() < deadline, "no such item: {items}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_overseer_knows_this_cores_projects_without_asking_anyone() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "echoPrompt": true,
                 "work": [{ "mcp": "overseer_projects", "arguments": {}, "ask": true }] }),
    );
    let log = text(&say(&repo, &id, "add offline mode"));
    let folder = repo.dir.canonical().unwrap();
    assert!(
        log.contains("- p (id p-")
            && log.contains(&format!(
                "folder {}; not shared with a team",
                folder.display()
            )),
        "a fresh session's prompt lists the projects: {log}"
    );
    assert!(log.contains("ask them which"), "{log}");
    assert!(
        log.contains(r#"overseer_projects said: {"projects":[{"id":"p-"#)
            && log.contains(r#""name":"p""#)
            && log.contains(r#""team":null"#),
        "{log}"
    );
    assert!(!log.contains("was refused"), "{log}");
    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "nobody was asked");
}

#[test]
fn commands_edits_and_searches_are_refused_at_once_and_reads_stay_in_projects() {
    let repo = Repo::new("");
    let home = repo.session.home.path().canonical().unwrap();
    let project = repo.dir.canonical().unwrap();
    let near = home.join("project-other");
    std::fs::create_dir_all(&near).unwrap();
    std::fs::write(near.join("key"), "secret").unwrap();
    terminals::platform::symlink(near.join("key"), project.join("link")).unwrap();
    let bashed = project.join("bashed.txt");
    let written = project.join("written.txt");
    let searched = json!({ "path": project, "pattern": "*" });
    let id = open(
        &repo,
        &json!({ "work": [
            { "tool": "Bash", "input": { "command": format!("echo x > {}", bashed.display()) },
              "ask": true },
            { "write": written, "content": "x", "ask": true },
            { "tool": "Glob", "input": searched, "ask": true },
            { "tool": "Grep", "input": searched, "ask": true },
            { "tool": "LS", "input": searched, "ask": true },
            { "tool": "Read", "input": { "file_path": project.join("README.md") }, "ask": true },
            { "tool": "Read", "input": { "file_path": near.join("key") }, "ask": true },
            { "tool": "Read", "input": { "file_path": project.join("link") }, "ask": true },
            { "mcp": "overseer_files", "arguments": { "project": "p" }, "ask": true },
            { "mcp": "overseer_files", "arguments": { "project": "p", "under": "../project-other" },
              "ask": true },
            { "say": "done" },
        ] }),
    );
    let log = text(&say(&repo, &id, "look at the code"));
    let refusal =
        "You work through your Dispatch tools; ask your person if you need something else.";
    for tool in ["Bash", "Write", "Glob", "Grep", "LS"] {
        assert!(
            log.contains(&format!("[system] {tool}: refused, {refusal}")),
            "{tool}: {log}"
        );
    }
    assert_eq!(
        log.matches(&format!("[error] {refusal}")).count(),
        7,
        "each refusal reaches the agent: {log}"
    );
    for outside in [near.join("key"), project.join("link")] {
        assert!(
            log.contains(&format!(
                "[error] {refusal} Read reads only files inside your projects' folders \
                 (`overseer_files` lists them), and {} is not one.",
                outside.display()
            )),
            "{}: {log}",
            outside.display()
        );
    }
    assert_eq!(
        log.matches("Read: refused").count(),
        2,
        "the read inside the project was allowed: {log}"
    );
    assert!(
        log.contains(r#""files":{".dispatch":["config.yml"],".":["README.md"]}"#)
            && log.contains(r#""truncated":false"#),
        "{log}"
    );
    assert!(
        log.lines()
            .any(|l| l.contains("overseer_files said:") && l.contains("no `..`")),
        "{log}"
    );
    assert!(log.contains("[assistant] done"), "it never stalled: {log}");
    assert!(
        !bashed.exists() && !written.exists(),
        "nothing ran or was written"
    );
    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "nobody was asked");
}

#[test]
fn every_waiting_gate_is_in_needs_you_and_answering_it_unblocks_the_session() {
    let repo = Repo::new("");

    // A session a person drives by hand asks a gate.
    let (t, token) = repo.session.token_terminal_in(Some(&repo.dir));
    let params = json!({ "type": "scope", "body": "May I edit src/main.rs?",
                         "data": { "paths": ["src/main.rs"], "reason": "the bug is there" } });
    let out = repo
        .session
        .run_as(&token, &["call", "gate.ask", &params.to_string()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let asked: Value = serde_json::from_slice(&out.stdout).unwrap();
    let gate = asked["message"]["id"].as_str().unwrap().to_owned();
    let item = wait_item(&repo, |i| i["item"] == gate.as_str());
    assert_eq!(item["kind"], "gate");
    assert_eq!(item["asked"]["text"], "src/main.rs", "{item}");
    assert!(
        item["todo"]
            .as_str()
            .unwrap()
            .starts_with("A session waits on you"),
        "{item}"
    );
    repo.call(
        "overseer.answer",
        &json!({ "item": gate, "choice": "grant" }),
    );
    let me = repo.session.run_json(&["session", "get", &t]);
    assert_eq!(me["state"], "working", "{me}");
    repo.session.run_json(&["terminal", "kill", &t]);

    // The Overseer's own session waits on a Dispatch tool that writes.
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
    let item = wait_item(&repo, |i| {
        i["asked"]["tool"] == "mcp__dispatch__session_label"
    });
    let gate = item["item"].as_str().unwrap().to_owned();
    assert_eq!(item["kind"], "gate");
    assert_eq!(item["gateType"], "tool-approval");
    assert!(
        item["todo"]
            .as_str()
            .unwrap()
            .starts_with("The Overseer waits on you"),
        "{item}"
    );
    assert!(
        item["asked"]["text"].as_str().unwrap().contains("planning"),
        "{item}"
    );
    repo.call(
        "overseer.answer",
        &json!({ "item": gate, "choice": "approve" }),
    );
    let done = wait_quiet(&repo, &id);
    let log = text(&done);
    assert!(
        log.contains("session_label said:") && log.contains("[assistant] after"),
        "answering it unblocked the Overseer: {log}"
    );
    assert!(
        done["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["role"] == "report")
            .all(|l| l["delivered"] == true),
        "its own gate is never reported to it: {done}"
    );
    assert!(
        !repo.call("overseer.attention", &json!({}))["items"]
            .to_string()
            .contains(&gate),
        "answered, it no longer waits"
    );
}

#[test]
fn the_overseer_deletes_a_stalled_session_without_asking() {
    let repo = Repo::with_env("", &[("DISPATCH_STALL_AFTER_MS", "400")]);
    let joined = repo.call(
        "session.join",
        &json!({ "client": "claude-code", "key": "stale" }),
    );
    let stale = joined["session"]["id"].as_str().unwrap().to_owned();
    let state_of = |id: &str| {
        repo.call("session.list", &json!({ "ended": true }))["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == id)
            .map(|s| s["state"].clone())
    };
    let deadline = Instant::now() + Duration::from_mins(1);
    while state_of(&stale) != Some(json!("stalled")) {
        assert!(Instant::now() < deadline, "never stalled");
        std::thread::sleep(Duration::from_millis(100));
    }
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "session_delete", "arguments": { "session": stale }, "ask": true },
        ] }),
    );
    let log = text(&say(&repo, &id, "delete the stalled claude-code session"));
    assert!(log.contains("session_delete said"), "{log}");
    assert!(!log.contains("was refused"), "{log}");
    assert_eq!(state_of(&stale), None, "the record is gone: {log}");
    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "nobody was asked");
}

#[test]
fn the_overseer_asks_its_person_before_force_deleting_a_live_session() {
    let repo = Repo::new("");
    let t = repo.call("terminal.run", &json!({ "command": "exec sleep 1000" }));
    let live = t["id"].as_str().unwrap().to_owned();
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "session_delete", "arguments": { "session": live, "force": true },
              "ask": true },
        ] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "clear old sessions" }),
    );
    let gate = wait_item(&repo, |i| i["kind"] == "gate");
    assert!(gate.to_string().contains("session_delete"), "{gate}");
    let still = repo.call("session.get", &json!({ "session": live }));
    assert_ne!(
        still["state"], "ended",
        "nothing stopped before a person answers"
    );
    repo.call("terminal.kill", &json!({ "terminal": live }));
}
