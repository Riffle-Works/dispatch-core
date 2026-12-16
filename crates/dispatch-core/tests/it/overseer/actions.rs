//! Step 5: an action the Overseer takes on its own asks its person unless
//! granted; a denied one is not taken and the Overseer is told; one for
//! everyone is refused unless this core leads.

use serde_json::{Value, json};

use super::first::{fail_a_run, wait_action};
use super::talk::{open, say, text, wait_quiet};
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

/// The Overseer acts when the person says "please act", and when it wakes
/// on its own to report something.
fn act_script(arguments: &Value) -> Value {
    let act = json!({ "mcp": "overseer_act", "arguments": arguments });
    json!({ "echoPrompt": true, "when": [
        { "contains": "Nobody has spoken", "steps": [act] },
        { "contains": "please act", "steps": [act] },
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
    // A run failing wakes the Overseer, which acts on its own: it asks.
    fail_a_run(&repo, "Elsewhere");
    let asked = wait_action(&repo, |a| a["state"] == "queued" && a["gate"].is_string());
    let log = text(&wait_quiet(&repo, &id));
    assert!(
        log.contains("overseer_act said:") && log.contains(r#""queued":true"#),
        "{log}"
    );
    let gate = asked["gate"].as_str().unwrap();
    let gates = repo.call("overseer.attention", &json!({}))["gates"].to_string();
    assert!(gates.contains("requeue") && gates.contains(gate), "{gates}");
    repo.call(
        "gate.answer",
        &json!({ "gate": gate, "choice": "deny", "body": "leave it to Sam" }),
    );
    let denied = wait_action(&repo, |a| a["state"] == "denied");
    assert_eq!(denied["done"], false);
    assert!(stuck_ids(&repo).contains(&task), "the claim stays");

    // The next turn tells the Overseer.
    let log = text(&say(&repo, &id, "what happened?"));
    let told = log
        .lines()
        .rev()
        .find(|l| l.starts_with("[assistant] prompt:"))
        .unwrap();
    assert!(
        told.contains("you asked for was denied: leave it to Sam. It was not taken."),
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
    fail_a_run(&repo, "Elsewhere");
    let done = wait_action(&repo, |a| a["state"] == "done");
    assert_eq!(done["consent"], "grant", "{done}");
    let log = text(&wait_quiet(&repo, &id));
    assert!(log.contains(r#""done":true"#), "{log}");
    assert!(!stuck_ids(&repo).contains(&task), "the claim is gone");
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
    assert_eq!(run["kind"], "dispatch", "start-run is dispatch's old name");
    assert_eq!(run["consent"], "operator");
    // The fake agent may already be done: list finished runs too.
    let runs = repo.call("run.list", &json!({ "all": true }))["runs"].to_string();
    assert!(runs.contains(&first), "{runs}");
}

/// A milestone of two tasks, and the Overseer asking to dispatch it: the
/// milestone, its tasks and the queued action.
fn ask_for_a_milestone(repo: &Repo) -> (String, Vec<String>, Value) {
    let task = |title: &str, after: &[usize]| {
        json!({ "title": title, "description": "Do it.", "acceptanceCriteria": ["done"],
                "blockedByIndices": after, "priority": "medium" })
    };
    let applied = repo.call(
        "plan.apply",
        &json!({ "project": "p", "proposal": {
            "milestone": { "title": "Ship the widget", "description": "All of it." },
            "tasks": [task("Design it", &[]), task("Build it", &[0])] } }),
    );
    let m = applied["milestone"].as_str().unwrap().to_owned();
    let tasks: Vec<String> = applied["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_owned())
        .collect();
    let call =
        json!({ "mcp": "milestone_dispatch", "arguments": { "project": "p", "milestone": m } });
    let id = open(
        repo,
        &json!({ "when": [{ "contains": "please act", "steps": [call] }], "work": [{ "say": "ok" }] }),
    );
    // Even asked for in the person's own words, it goes through their gate.
    say(repo, &id, "please act");
    let asked = wait_action(repo, |a| a["kind"] == "dispatch-milestone");
    assert_eq!(asked["state"], "queued", "{asked}");
    (m, tasks, asked)
}

#[test]
fn a_milestone_dispatch_asks_its_person_naming_the_milestone_and_its_tasks() {
    let config = format!("runner:\n  agents:\n    claude:\n      program: {FAKE}\n");
    let repo = Repo::new(&config);
    let (m, tasks, asked) = ask_for_a_milestone(&repo);
    let summary = asked["summary"].as_str().unwrap();
    assert!(
        summary.contains("\"Ship the widget\"") && summary.contains("its 2 open tasks (of 2)"),
        "{summary}"
    );
    let gate = repo.call("gate.get", &json!({ "gate": asked["gate"] }));
    let bound = gate.to_string();
    assert!(
        tasks
            .iter()
            .all(|t| bound.contains(&format!("\"id\":\"{t}\"")))
            && bound.contains("\"bound\""),
        "the gate carries the tasks it covers: {bound}"
    );
    assert_eq!(
        repo.call("run.list", &json!({ "all": true }))["runs"],
        json!([])
    );
    // A task added after asking is not part of what was approved.
    let added = repo.call(
        "task.create",
        &json!({ "project": "p", "title": "Added later", "parent": m }),
    )["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    let done = wait_action(&repo, |a| {
        a["kind"] == "dispatch-milestone" && a["state"] != "queued"
    });
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["runs"].as_array().unwrap().len(), 1, "{done}");
    let shown = repo.call(
        "milestone.progress",
        &json!({ "project": "p", "milestone": m }),
    );
    assert_eq!(shown["dispatch"]["state"], "running");
    let child = |id: &str| {
        shown["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(child(&tasks[1])["queued"], true);
    assert_eq!(child(&added)["queued"], false, "{shown}");
    assert!(child(&added)["run"].is_null(), "{shown}");
}

#[test]
fn a_milestone_edited_after_asking_is_not_dispatched() {
    let config = format!("runner:\n  agents:\n    claude:\n      program: {FAKE}\n");
    let repo = Repo::new(&config);
    let (_, tasks, asked) = ask_for_a_milestone(&repo);
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": tasks[1], "title": "Build something else" }),
    );
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    let failed = wait_action(&repo, |a| {
        a["kind"] == "dispatch-milestone" && a["state"] != "queued"
    });
    assert_eq!(failed["state"], "failed", "{failed}");
    let said = failed["outcome"].as_str().unwrap();
    assert!(
        said.contains("the milestone changed since you approved; ask again"),
        "{said}"
    );
    assert_eq!(
        repo.call("run.list", &json!({ "all": true }))["runs"],
        json!([])
    );
}

#[test]
fn a_task_edited_after_its_approval_waits_on_its_person_before_it_starts() {
    let config = format!("runner:\n  agents:\n    claude:\n      program: {FAKE}\n");
    let repo = Repo::new(&config);
    let (m, tasks, asked) = ask_for_a_milestone(&repo);
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| {
        a["kind"] == "dispatch-milestone" && a["state"] == "done"
    });
    let (design, build) = (&tasks[0], &tasks[1]);
    // Build is queued behind design; it is edited, then design is done.
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": build, "title": "Build it differently" }),
    );
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": design, "status": "done" }),
    );
    // Its item names the project by id: find it by kind and task.
    let deadline = std::time::Instant::now() + std::time::Duration::from_mins(1);
    let (item, waiting) = loop {
        let attention = repo.call("overseer.attention", &json!({}));
        let found = attention["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["kind"] == "milestone-task" && i["task"] == build.as_str())
            .cloned();
        if let Some(i) = found {
            break (
                i["item"].as_str().unwrap().to_owned(),
                i["todo"].to_string(),
            );
        }
        assert!(
            std::time::Instant::now() < deadline,
            "not in Needs you: {attention}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert!(item.ends_with(&format!(":{m}:{build}")), "{item}");
    assert!(
        waiting.contains("changed since you approved its dispatch"),
        "{waiting}"
    );
    let progress = |repo: &Repo| {
        repo.call(
            "milestone.progress",
            &json!({ "project": "p", "milestone": m }),
        )["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == build.as_str())
            .unwrap()
            .clone()
    };
    let held = progress(&repo);
    assert_eq!(
        (held["held"].clone(), held["run"].clone()),
        (json!(true), Value::Null)
    );

    // Its person approves it again: it starts as it is now.
    let answered = repo.call(
        "overseer.answer",
        &json!({ "item": item, "choice": "approve" }),
    );
    assert!(
        answered["outcome"]
            .as_str()
            .unwrap()
            .contains("1 runs started"),
        "{answered}"
    );
    let started = progress(&repo);
    assert_eq!(started["held"], false);
    assert!(started["run"].is_string(), "{started}");
    let gone = repo.call("overseer.attention", &json!({})).to_string();
    assert!(!gone.contains(&item), "{gone}");
}
