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
    // A requeue is the Overseer's to decide by default; this person wants
    // it proposed.
    repo.call(
        "policy.set",
        &json!({ "kind": "send-back", "mode": "propose" }),
    );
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

/// An action that asks is listed with everything else that waits on the
/// person, so a screen that draws `items` shows it and can answer it.
#[test]
fn an_action_that_asks_is_among_what_waits_on_the_person() {
    let repo = Repo::new("");
    repo.call("policy.set", &json!({ "kind": "send-back", "mode": "ask" }));
    let task = stuck_task(&repo);
    lead_here(&repo);
    open(
        &repo,
        &act_script(&json!({ "kind": "requeue", "project": "p", "task": task })),
    );
    fail_a_run(&repo, "Elsewhere");
    let asked = wait_action(&repo, |a| a["state"] == "queued" && a["gate"].is_string());
    let gate = &asked["gate"];
    let listed = || {
        let items = repo.call("overseer.attention", &json!({}))["items"].clone();
        let of_gate = |i: &&Value| i["item"] == *gate;
        items.as_array().unwrap().iter().find(of_gate).cloned()
    };
    let item = listed().expect("it waits on the person");
    assert_eq!(item["kind"], "gate", "{item}");
    assert_eq!(item["gateType"], "overseer-action", "{item}");
    assert_eq!(item["level"], "person", "{item}");
    assert!(item["project"].is_string(), "{item}");
    assert_eq!(item["asked"]["text"], asked["summary"], "{item}");

    repo.call(
        "overseer.answer",
        &json!({ "item": gate, "choice": "deny" }),
    );
    wait_action(&repo, |a| a["id"] == asked["id"] && a["state"] == "denied");
    assert!(listed().is_none(), "answered, so it waits no more");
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
    // Reassigning asks the person by default; this person lets a grant
    // cover it.
    repo.call(
        "policy.set",
        &json!({ "kind": "outside", "mode": "propose" }),
    );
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
pub(super) fn ask_for_a_milestone(repo: &Repo) -> (String, Vec<String>, Value) {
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
