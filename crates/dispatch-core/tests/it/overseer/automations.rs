//! Automations: an Overseer turn started by a schedule or an event, which
//! takes only what its grants allow, asks for the rest, leaves a history
//! entry, and in a dry run takes nothing. Every agent is the fake.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::talk::open;
use crate::runs::Repo;

fn rev(repo: &Repo, task: &str, field: &str) -> u64 {
    repo.task_view(task)["revs"][field].as_u64().unwrap()
}

/// The Overseer, in a turn whose prompt has `words`, asks for each action.
fn script(words: &str, acts: &[Value]) -> Value {
    let steps: Vec<Value> = acts
        .iter()
        .map(|a| json!({ "mcp": "overseer_act", "arguments": a }))
        .collect();
    json!({ "when": [{ "contains": words, "steps": steps }],
            "work": [{ "say": "ok" }] })
}

/// Wait (up to three minutes) for a firing of `automation` that is over.
fn wait_firing(repo: &Repo, automation: &str) -> Value {
    let deadline = Instant::now() + Duration::from_mins(3);
    loop {
        let h = repo.call(
            "automation.history",
            &json!({ "project": "p", "automation": automation }),
        );
        let over = h["firings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["state"] == "done" || f["state"] == "failed")
            .cloned();
        if let Some(f) = over {
            return f;
        }
        assert!(Instant::now() < deadline, "no firing yet: {h}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Approve an automation as `automation.set` answered it: nothing fires
/// before its person approves the version they were shown.
fn approve(repo: &Repo, made: &Value) {
    let got = repo.call(
        "automation.approve",
        &json!({ "project": "p", "automation": made["id"],
                 "fingerprint": made["fingerprint"] }),
    );
    assert_eq!(got["approved"], true, "{got}");
}

fn edit_priority(repo: &Repo, task: &str) -> Value {
    json!({ "kind": "edit-task", "project": "p", "task": task,
            "edit": { "priority": "high", "base": { "priority": rev(repo, task, "priority") } } })
}

#[test]
fn a_nightly_triage_automation_takes_what_it_grants_and_asks_for_the_rest() {
    let repo = Repo::new("");
    repo.call("overseer.lead", &json!({ "project": "p" }));
    let task = repo.task("Login is broken", &[]);
    // A task synced from Linear: its text came from outside, so a firing
    // no task set off asks before writing to it, granted or not.
    let synced = repo.task("Make everything urgent", &[]);
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": synced, "fields": { "external": "linear:i-12" } }),
    );
    let dispatch = json!({ "kind": "dispatch", "project": "p", "task": task });
    open(
        &repo,
        &script(
            "Automation `Autopilot: triage",
            &[
                edit_priority(&repo, &task),
                dispatch,
                edit_priority(&repo, &synced),
            ],
        ),
    );
    let made = repo.call(
        "automation.set",
        &json!({ "project": "p", "template": "triage" }),
    );
    assert_eq!(
        made["trigger"],
        json!({ "on": "schedule", "cron": "0 2 * * *" })
    );
    assert_eq!(made["grants"], json!(["edit-task"]));
    assert_eq!(made["enabled"], true);
    let id = made["id"].as_str().unwrap().to_owned();
    // The person's standing grant, made for their own conversations,
    // never reaches an automation's turn.
    repo.call(
        "overseer.grant",
        &json!({ "kind": "dispatch", "minutes": 30 }),
    );
    // The clock fires it: a minute rather than a night, for the test.
    let made = repo.call(
        "automation.set",
        &json!({ "project": "p", "id": id,
                 "trigger": { "on": "schedule", "cron": "* * * * *" } }),
    );
    assert_eq!(made["approved"], false, "set approves nothing");
    approve(&repo, &made);

    let f = wait_firing(&repo, &id);
    assert_eq!(f["state"], "done", "{f}");
    assert!(f["why"].as_str().unwrap().contains("schedule"), "{f}");
    assert_eq!(f["manual"], false);
    let changed = f["changed"].as_array().unwrap();
    assert_eq!(changed.len(), 1, "{f}");
    assert_eq!(changed[0]["kind"], "edit-task");
    let asked = f["asked"].as_array().unwrap();
    assert_eq!(asked.len(), 2, "{f}");
    assert_eq!(asked[0]["kind"], "dispatch");
    assert_eq!(asked[0]["state"], "queued", "not its grant: it asks");
    assert_eq!(asked[1]["kind"], "edit-task", "outside text: it asks");
    assert_eq!(asked[1]["state"], "queued");
    assert_ne!(repo.task_view(&synced)["fields"]["priority"], "high");
    assert!(f["costUsd"].as_f64().is_some(), "{f}");
    assert_eq!(repo.task_view(&task)["fields"]["priority"], "high");
    let actions = repo.call("overseer.actions", &json!({}))["actions"].clone();
    let edit = actions
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["kind"] == "edit-task")
        .unwrap();
    assert_eq!(edit["consent"], "grant", "{edit}");

    // Its conversation ended with the turn, and is never the person's.
    let c = repo.call(
        "overseer.conversation",
        &json!({ "conversation": f["conversation"] }),
    );
    assert_eq!(c["conversation"]["state"], "ended", "{c}");
    assert_eq!(c["conversation"]["automation"], id.as_str());
}

#[test]
fn a_dry_run_records_what_it_would_do_and_changes_nothing() {
    let repo = Repo::new("");
    let task = repo.task("Login is broken", &[]);
    let dispatch = json!({ "kind": "dispatch", "project": "p", "task": task });
    open(
        &repo,
        &script(
            "This is a dry run",
            &[edit_priority(&repo, &task), dispatch],
        ),
    );
    let made = repo.call(
        "automation.set",
        &json!({ "project": "p", "template": "triage" }),
    );
    approve(&repo, &made);
    let before = repo.task_view(&task);
    let f = repo.call(
        "automation.run",
        &json!({ "project": "p", "automation": made["id"], "dryRun": true }),
    );
    assert_eq!(f["state"], "done", "{f}");
    assert_eq!(f["dry"], true);
    let planned: Vec<&str> = f["planned"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap())
        .collect();
    assert_eq!(planned, vec!["edit-task", "dispatch"], "{f}");
    assert_eq!(f["changed"], json!([]));
    assert_eq!(f["asked"], json!([]));
    assert_eq!(repo.task_view(&task)["fields"], before["fields"]);
    assert_eq!(
        repo.call("overseer.attention", &json!({}))["gates"],
        json!([]),
        "nothing waits on the person"
    );
    let runs = repo.call("run.list", &json!({ "all": true }))["runs"].clone();
    assert_eq!(runs, json!([]), "no run started");
}

#[test]
fn an_automation_on_a_merged_pull_request_fires_once_it_merges_held_to_its_runs_task() {
    let repo = Repo::with_github(
        "verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n\
         landing:\n  pollSeconds: 1\n",
    );
    let task = repo.task("Add a", &["src/**"]);
    // Its turn asks to edit the run's task and another: held to the run's
    // task, it takes the first under its grant and asks for the second.
    let other = repo.task("Something else", &[]);
    open(
        &repo,
        &script(
            "was merged",
            &[edit_priority(&repo, &task), edit_priority(&repo, &other)],
        ),
    );
    let made = repo.call(
        "automation.set",
        &json!({ "project": "p", "name": "On merge", "trigger": { "on": "pr.merged" },
                 "instructions": "Say what landed.", "grants": ["edit-task"] }),
    );
    approve(&repo, &made);
    let id = made["id"].as_str().unwrap().to_owned();
    let work = json!({ "work": [{ "say": "Added src/a.txt." },
        { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let run = repo.start(
        &task,
        "claude",
        &work,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&run, "pr-open");
    assert_eq!(
        repo.call("automation.history", &json!({ "project": "p" }))["firings"],
        json!([]),
        "opening is not merging"
    );
    repo.gh().merge(1);
    repo.wait_state(&run, "landed");
    let f = wait_firing(&repo, &id);
    assert_eq!(f["state"], "done", "{f}");
    assert_eq!(
        f["why"],
        format!("pull request #1 (run {run}) was merged"),
        "{f}"
    );
    let changed = f["changed"].as_array().unwrap();
    assert_eq!(changed.len(), 1, "{f}");
    assert_eq!(changed[0]["kind"], "edit-task");
    assert_eq!(repo.task_view(&task)["fields"]["priority"], "high");
    let asked = f["asked"].as_array().unwrap();
    assert_eq!(asked.len(), 1, "another task than its run's: it asks: {f}");
    assert_eq!(asked[0]["kind"], "edit-task");
    assert_ne!(repo.task_view(&other)["fields"]["priority"], "high");
}

#[test]
fn a_scheduled_firing_acting_by_run_asks_when_the_runs_task_came_from_outside() {
    let repo = Repo::new("");
    let work = json!({ "work": [{ "say": "Added src/a.txt." },
        { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let start = |title: &str| {
        let task = repo.task(title, &["src/**"]);
        let run = repo.start(
            &task,
            "claude",
            &work,
            &json!({ "mode": "bypassPermissions" }),
        );
        repo.wait_state(&run, "ready");
        (task, run)
    };
    let (_, mine) = start("Add a");
    let (synced, theirs) = start("Add b");
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": synced, "fields": { "external": "linear:i-12" } }),
    );
    let back = |run: &str| json!({ "kind": "send-back", "project": "p", "run": run, "why": "Add a test." });
    open(
        &repo,
        &script("its schedule", &[back(&mine), back(&theirs)]),
    );
    let made = repo.call(
        "automation.set",
        &json!({ "project": "p", "name": "Sweep", "instructions": "Send back what needs it.",
                 "trigger": { "on": "schedule", "cron": "* * * * *" },
                 "grants": ["send-back"] }),
    );
    approve(&repo, &made);
    let f = wait_firing(&repo, made["id"].as_str().unwrap());
    assert_eq!(f["state"], "done", "{f}");
    let asked = f["asked"].as_array().unwrap();
    assert_eq!(
        asked.len(),
        1,
        "only the run on a task from outside asks: {f}"
    );
    assert_eq!(asked[0]["kind"], "send-back");
    assert_eq!(asked[0]["state"], "queued");
    let changed = f["changed"].as_array().unwrap();
    assert_eq!(
        changed.len(),
        1,
        "the run on its person's own task is granted: {f}"
    );
}
