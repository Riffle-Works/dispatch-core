//! What the Overseer's own session may do: read every project, change none
//! directly, and use only its read tools without anyone deciding.

use std::time::{Duration, Instant};

use serde_json::json;

use super::talk::{open, say, text, wait_quiet};
use crate::runs::Repo;

#[test]
fn the_overseer_reads_every_project_but_changes_none_directly() {
    let repo = Repo::new("");
    let a = repo.task("Task in p", &[]);
    let other = repo.session.home.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    repo.session
        .run_json(&["project", "add", other.to_str().unwrap(), "--name", "q"]);
    let b = repo.call(
        "task.create",
        &json!({ "project": "q", "title": "Task in q" }),
    )["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut steps = Vec::new();
    for project in ["p", "q"] {
        steps.push(json!({ "mcp": "task_list", "arguments": { "project": project } }));
    }
    for (project, id) in [("p", &a), ("q", &b)] {
        steps.push(json!({ "core": "task.set",
            "params": { "project": project, "id": id, "title": "taken over" } }));
        steps.push(json!({ "core": "doc.save",
            "params": { "project": project, "doc": "d-1", "body": "x", "base": 1 } }));
    }
    let id = open(&repo, &json!({ "work": steps }));
    let log = text(&say(&repo, &id, "look and touch"));
    assert!(
        log.contains("Task in p") && log.contains("Task in q"),
        "{log}"
    );
    for project in ["p", "q"] {
        for method in ["task.set", "doc.save"] {
            let refused = format!("works outside project `{project}`");
            assert!(
                log.lines()
                    .any(|l| l.contains(&format!("{method} said:")) && l.contains(&refused)),
                "{method} on {project} is refused: {log}"
            );
        }
    }
    assert_eq!(repo.task_view(&a)["fields"]["title"], "Task in p");
    let still = repo.call("task.get", &json!({ "project": "q", "id": b }));
    assert_eq!(still["fields"]["title"], "Task in q");
}

#[test]
fn a_dispatch_tool_that_writes_asks_the_overseers_person() {
    let repo = Repo::new("");
    let task = repo.task("Fix the login", &[]);
    let id = open(
        &repo,
        &json!({ "work": [{ "mcp": "task_comment", "ask": true,
                            "arguments": { "project": "p", "id": task, "text": "hi" } }] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "comment" }),
    );
    let deadline = Instant::now() + Duration::from_mins(1);
    let gate = loop {
        let gates = repo.call("overseer.attention", &json!({}))["gates"].clone();
        if let Some(g) = gates.as_array().unwrap().first() {
            break g.clone();
        }
        assert!(Instant::now() < deadline, "no gate was asked");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(
        gate["body"]
            .as_str()
            .unwrap()
            .contains("mcp__dispatch__task_comment"),
        "{gate}"
    );
    repo.call(
        "gate.answer",
        &json!({ "gate": gate["id"], "choice": "deny", "body": "not now" }),
    );
    let log = text(&wait_quiet(&repo, &id));
    assert!(
        log.contains("task_comment was refused: A person denied this: not now"),
        "{log}"
    );
    let records = repo.task_view(&task)["records"].to_string();
    assert!(
        !records.contains("\"hi\""),
        "no comment was made: {records}"
    );
}
