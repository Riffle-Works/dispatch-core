//! Step 5: the Overseer's actions ask its person unless granted; a denied
//! one is not taken and the Overseer is told; one for everyone is refused
//! unless this core leads.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::talk::{open, say, text};
use crate::runs::{FAKE, Repo};

/// A project whose task `t` is claimed by a holder no session here is.
fn stuck_task(repo: &Repo) -> String {
    let task = repo.task("Fix the login", &[]);
    repo.call(
        "task.claim",
        &json!({ "project": "p", "id": task, "holder": "ghost" }),
    );
    task
}

fn lead_here(repo: &Repo) {
    repo.call("overseer.lead", &json!({ "project": "p" }));
}

fn stuck_ids(repo: &Repo) -> Vec<String> {
    repo.call("overseer.stuck", &json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["task"].as_str().unwrap().to_owned())
        .collect()
}

fn wait_action(repo: &Repo, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let actions = repo.call("overseer.actions", &json!({}))["actions"].clone();
        if let Some(a) = actions.as_array().unwrap().iter().find(|a| ready(a)) {
            return a.clone();
        }
        assert!(Instant::now() < deadline, "no such action: {actions}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn act_script(arguments: &Value) -> Value {
    json!({ "echoPrompt": true, "when": [
        { "contains": "please act", "steps": [{ "mcp": "overseer_act", "arguments": arguments }] },
    ], "work": [{ "say": "ok" }] })
}

#[test]
fn a_denied_action_is_not_taken_and_the_overseer_is_told() {
    let repo = Repo::new("");
    let task = stuck_task(&repo);
    lead_here(&repo);
    assert_eq!(stuck_ids(&repo), vec![task.clone()]);
    let id = open(
        &repo,
        &act_script(&json!({ "kind": "requeue", "project": "p", "task": task })),
    );
    let log = text(&say(&repo, &id, "please act"));
    assert!(
        log.contains("overseer_act said:") && log.contains(r#""queued":true"#),
        "{log}"
    );

    let asked = wait_action(&repo, |a| a["state"] == "queued");
    let gate = asked["gate"].as_str().unwrap();
    let gates = repo.call("overseer.attention", &json!({}))["gates"].to_string();
    assert!(gates.contains("requeue") && gates.contains(gate), "{gates}");
    repo.call(
        "gate.answer",
        &json!({ "gate": gate, "choice": "deny", "body": "leave it to Sam" }),
    );
    let denied = wait_action(&repo, |a| a["state"] == "denied");
    assert_eq!(denied["done"], false);
    assert_eq!(stuck_ids(&repo), vec![task.clone()], "the claim stays");

    // The next turn tells the Overseer.
    let log = text(&say(&repo, &id, "what happened?"));
    let told = log
        .lines()
        .rev()
        .find(|l| l.starts_with("[assistant] prompt:"))
        .unwrap();
    assert!(
        told.contains("[Dispatch] Action") && told.contains("was denied: leave it to Sam"),
        "{told}"
    );
}

#[test]
fn a_granted_action_is_taken_at_once() {
    let repo = Repo::new("");
    let task = stuck_task(&repo);
    lead_here(&repo);
    repo.call(
        "overseer.grant",
        &json!({ "kind": "requeue", "minutes": 10 }),
    );
    let id = open(
        &repo,
        &act_script(&json!({ "kind": "requeue", "project": "p", "task": task })),
    );
    let log = text(&say(&repo, &id, "please act"));
    assert!(log.contains(r#""done":true"#), "{log}");
    assert!(stuck_ids(&repo).is_empty(), "the claim is gone");
    assert_eq!(repo.task_view(&task)["fields"]["status"], "ready");
    assert_eq!(
        repo.call("overseer.attention", &json!({}))["gates"],
        json!([])
    );
}

#[test]
fn an_action_for_everyone_is_refused_from_a_core_that_does_not_lead() {
    let repo = Repo::new("");
    let task = stuck_task(&repo);
    repo.call(
        "overseer.lead",
        &json!({ "project": "p", "core": "team-core" }),
    );
    repo.call(
        "overseer.grant",
        &json!({ "kind": "reassign", "minutes": 10 }),
    );
    let id = open(
        &repo,
        &act_script(
            &json!({ "kind": "reassign", "project": "p", "task": task, "assignee": "sam" }),
        ),
    );
    let log = text(&say(&repo, &id, "please act"));
    assert!(
        log.contains(r#""state":"failed""#) && log.contains("core `team-core` leads this project"),
        "the Overseer is told why: {log}"
    );
    let assignee = repo.task_view(&task)["fields"]["assignee"].clone();
    assert_ne!(assignee, "sam", "not reassigned");
}

#[test]
fn a_person_can_split_a_task_and_start_a_run_through_the_overseer() {
    let config = format!("runner:\n  agents:\n    claude:\n      program: {FAKE}\n");
    let repo = Repo::new(&config);
    let task = repo.task("Big task", &[]);
    lead_here(&repo);
    // The operator asking is a person deciding: no gate.
    let split = repo.call(
        "overseer.act",
        &json!({ "kind": "split", "project": "p", "task": task,
                 "parts": [{ "title": "First half" }, { "title": "Second half" }] }),
    );
    assert_eq!(split["state"], "done", "{split}");
    let listed = repo.call("task.list", &json!({ "project": "p" }))["tasks"].to_string();
    assert!(
        listed.contains("First half") && listed.contains("Second half"),
        "{listed}"
    );
    assert_eq!(repo.task_view(&task)["fields"]["status"], "dropped");

    let first = repo.task("Small task", &[]);
    let run = repo.call(
        "overseer.act",
        &json!({ "kind": "start-run", "project": "p", "task": first, "agent": "claude" }),
    );
    assert_eq!(run["state"], "done", "{run}");
    let runs = repo.call("run.list", &json!({}))["runs"].to_string();
    assert!(runs.contains(&first), "{runs}");
}
