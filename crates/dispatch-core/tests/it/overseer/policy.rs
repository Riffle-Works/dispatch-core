//! The policy table: for each kind of decision, whether a manager decides,
//! proposes or asks; enforced in core, whatever the agent tries.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::first::{fail_a_run, wait_action, wait_line};
use super::talk::{open, say, text, wait_quiet};
use crate::runs::{Repo, git};

const LOCAL: &str = "landing:\n  local: true\n";

fn writes_a() -> Value {
    json!({ "work": [{ "say": "Added src/a.txt." },
                     { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] })
}

/// A run of a new task, ready to merge here.
fn ready_run(repo: &Repo) -> String {
    let task = repo.task("Add a", &[]);
    let run = repo.start(
        &task,
        "claude",
        &writes_a(),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&run, "ready");
    run
}

fn modes(repo: &Repo, scope: &Value) -> Vec<Value> {
    repo.call("policy.get", &json!({ "scope": scope }))["policy"]
        .as_array()
        .unwrap()
        .clone()
}

fn mode_of(rows: &[Value], kind: &str) -> (String, String) {
    let row = rows.iter().find(|r| r["kind"] == kind).unwrap();
    (
        row["mode"].as_str().unwrap().to_owned(),
        row["from"].as_str().unwrap().to_owned(),
    )
}

#[test]
fn defaults_match_the_spec_table() {
    let repo = Repo::new("");
    let rows = modes(&repo, &Value::Null);
    let want = [
        ("approach", "propose"),
        ("split", "decide"),
        ("send-back", "decide"),
        ("merge", "propose"),
        ("release", "propose"),
        ("permission", "decide"),
        ("ui-call", "decide"),
        ("keys", "ask"),
        ("outside", "ask"),
        ("irreversible", "ask"),
        ("direction", "ask"),
        ("stuck", "ask"),
    ];
    assert_eq!(rows.len(), want.len(), "{rows:?}");
    for (kind, mode) in want {
        assert_eq!(
            mode_of(&rows, kind),
            (mode.to_owned(), "default".to_owned()),
            "{kind}"
        );
    }
}

#[test]
fn a_project_override_beats_the_global_mode() {
    let repo = Repo::new("");
    repo.call("policy.set", &json!({ "kind": "merge", "mode": "decide" }));
    repo.call(
        "policy.set",
        &json!({ "kind": "merge", "mode": "ask",
                 "scope": { "level": "workspace", "project": "p" } }),
    );
    let listed = repo.call("project.list", &json!({}));
    let project = listed["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "p")
        .and_then(|p| p["id"].as_str())
        .unwrap()
        .to_owned();
    let here = modes(&repo, &json!({ "level": "workspace", "project": "p" }));
    assert_eq!(
        mode_of(&here, "merge"),
        ("ask".to_owned(), format!("workspace:{project}"))
    );
    assert_eq!(
        mode_of(&here, "split"),
        ("decide".to_owned(), "default".to_owned())
    );
    let everywhere = modes(&repo, &Value::Null);
    assert_eq!(
        mode_of(&everywhere, "merge"),
        ("decide".to_owned(), "global".to_owned())
    );
}

/// A run ready to merge here whose merge the Overseer, on its own,
/// proposed: the run and the queued action.
fn propose_a_merge(repo: &Repo) -> (String, Value) {
    let id = open(repo, &json!({ "work": [{ "say": "ok" }] }));
    // The run stops on a gate, so its id is known before it is ready.
    let task = repo.task("Add a", &[]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "mkdir -p src && echo a > src/a.txt" }, "ask": true },
        { "commit": "Add a" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    let gate = repo.wait_gate(&run);
    wait_quiet(repo, &id);
    // On its own (no line of the person's), the Overseer merges the run.
    let merge = json!({ "core": "run.merge", "params": { "run": run } });
    super::first::rescript(
        repo,
        &json!({ "when": [{ "contains": "Nobody has spoken", "steps": [merge] }],
                 "work": [{ "say": "ok" }] }),
    );
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    repo.wait_state(&run, "ready");
    let proposed = wait_action(repo, |a| {
        a["kind"] == "merge" && a["queued"] == true && a["gate"].is_string()
    });
    (run, proposed)
}

#[test]
fn an_overseer_merge_under_propose_becomes_a_proposal_and_merges_on_yes() {
    let repo = Repo::new(LOCAL);
    let (run, proposed) = propose_a_merge(&repo);
    let items = repo.call("overseer.attention", &json!({}))["items"].clone();
    let proposal = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "proposal")
        .unwrap_or_else(|| panic!("no proposal in Needs you: {items}"));
    assert_eq!(proposal["item"], proposed["gate"], "{proposal}");
    assert_eq!(repo.run(&run)["state"], "ready", "nothing merged yet");
    let head = git(&worktree(&repo, &run), &["rev-parse", "HEAD"]);
    let summary = proposed["summary"].as_str().unwrap();
    assert!(
        summary.contains(&head[..12]),
        "it shows the commit it merges: {summary}"
    );

    repo.call(
        "gate.answer",
        &json!({ "gate": proposed["gate"], "choice": "approve" }),
    );
    let done = wait_action(&repo, |a| a["kind"] == "merge" && a["done"] == true);
    assert_eq!(done["consent"], "gate", "{done}");
    repo.wait_state(&run, "landed");
}

#[test]
fn a_yes_to_a_merge_lapses_when_the_run_moved_and_it_asks_again() {
    let repo = Repo::new(LOCAL);
    let (run, proposed) = propose_a_merge(&repo);
    // The run's head moves after the person was shown it.
    let dir = worktree(&repo, &run);
    std::fs::write(dir.join("src/b.txt"), "b\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "Add b"]);
    let moved = git(&dir, &["rev-parse", "HEAD"]);

    repo.call(
        "gate.answer",
        &json!({ "gate": proposed["gate"], "choice": "approve" }),
    );
    let lapsed = wait_action(&repo, |a| {
        a["id"] == proposed["id"] && a["state"] == "failed"
    });
    assert!(
        lapsed["outcome"]
            .as_str()
            .unwrap()
            .contains("changed since your person said yes"),
        "{lapsed}"
    );
    assert_eq!(
        repo.run(&run)["state"],
        "ready",
        "nothing merged on a stale yes"
    );
    let again = wait_action(&repo, |a| {
        a["kind"] == "merge"
            && a["queued"] == true
            && a["gate"].is_string()
            && a["id"] != proposed["id"]
    });
    assert!(
        again["summary"].as_str().unwrap().contains(&moved[..12]),
        "the fresh proposal shows the new head: {again}"
    );
    repo.call(
        "gate.answer",
        &json!({ "gate": again["gate"], "choice": "approve" }),
    );
    repo.wait_state(&run, "landed");
}

/// A run's worktree folder.
fn worktree(repo: &Repo, run: &str) -> PathBuf {
    PathBuf::from(repo.run(run)["worktree"]["path"].as_str().unwrap())
}

#[test]
fn the_persons_own_words_satisfy_a_proposal() {
    let repo = Repo::new("");
    repo.call("overseer.lead", &json!({ "project": "p" }));
    repo.call(
        "policy.set",
        &json!({ "kind": "send-back", "mode": "propose" }),
    );
    let task = stuck_task(&repo);
    let requeue = json!({ "mcp": "overseer_act",
                          "arguments": { "kind": "requeue", "project": "p", "task": task } });
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "please requeue", "steps": [requeue] }],
                 "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "please requeue");
    let done = wait_action(&repo, |a| a["kind"] == "requeue" && a["done"] == true);
    assert!(
        done["consent"]
            .as_str()
            .unwrap()
            .starts_with("asked in line"),
        "{done}"
    );
}

#[test]
fn a_persons_line_never_merges() {
    let repo = Repo::new(LOCAL);
    let run = ready_run(&repo);
    let merge = json!({ "core": "run.merge", "params": { "run": run } });
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "hello there", "steps": [merge] }],
                 "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "hello there");
    let asked = wait_action(&repo, |a| a["kind"] == "merge");
    assert_eq!(asked["queued"], true, "a proposal, not a merge: {asked}");
    assert!(asked["gate"].is_string(), "{asked}");
    let head = git(&worktree(&repo, &run), &["rev-parse", "HEAD"]);
    assert!(
        asked["summary"].as_str().unwrap().contains(&head[..12]),
        "it names the commit it lands: {asked}"
    );
    assert_eq!(repo.run(&run)["state"], "ready", "nothing merged");
}

#[test]
fn a_relayed_merge_lands_only_the_head_the_person_saw() {
    let repo = Repo::new(LOCAL);
    let answer = json!({ "mcp": "overseer_answer", "arguments": { "choice": "merge" } });
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "yes merge it now",
                            "steps": [{ "sleepMs": 4000 }, answer] }],
                 "work": [{ "say": "ok" }] }),
    );
    let run = ready_run(&repo);
    wait_line(&repo, &id, "report", "passed its checks");
    wait_quiet(&repo, &id);
    // The person answers what was reported; the run moves before the
    // Overseer passes it on.
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "yes merge it now" }),
    );
    let dir = worktree(&repo, &run);
    std::fs::write(dir.join("src/b.txt"), "b\n").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "Add b"]);
    let said = wait_line(&repo, &id, "assistant", "overseer_answer said:");
    wait_quiet(&repo, &id);
    // The moved head is a new item, reported after the person spoke: their
    // word covers only the one they saw.
    assert!(
        said.contains("nothing waiting on your person takes"),
        "{said}"
    );
    assert_eq!(
        repo.run(&run)["state"],
        "ready",
        "the moved run is not merged: {said}"
    );
}

#[test]
fn a_grant_lifts_propose_but_not_ask() {
    let repo = Repo::new("");
    let refused = repo.refused("overseer.grant", &json!({ "kind": "keys", "minutes": 10 }));
    assert!(refused.contains("always asks"), "{refused}");
    // An action whose kind is set to ask is refused a grant too.
    repo.call("policy.set", &json!({ "kind": "approach", "mode": "ask" }));
    let refused = repo.refused(
        "overseer.grant",
        &json!({ "kind": "dispatch", "minutes": 10 }),
    );
    assert!(refused.contains("always asks"), "{refused}");

    // Requeue under propose, granted: taken at once on the Overseer's own.
    repo.call(
        "policy.set",
        &json!({ "kind": "send-back", "mode": "propose" }),
    );
    repo.call(
        "overseer.grant",
        &json!({ "kind": "requeue", "minutes": 10 }),
    );
    repo.call("overseer.lead", &json!({ "project": "p" }));
    let task = stuck_task(&repo);
    open(
        &repo,
        &own_act(&json!({ "kind": "requeue", "project": "p", "task": task })),
    );
    fail_a_run(&repo, "Elsewhere");
    let done = wait_action(&repo, |a| a["kind"] == "requeue" && a["done"] == true);
    assert_eq!(done["consent"], "grant", "{done}");

    // Set to ask, the same grant lifts nothing: it waits on its person.
    repo.call("policy.set", &json!({ "kind": "send-back", "mode": "ask" }));
    let other = stuck_task(&repo);
    super::first::rescript(
        &repo,
        &own_act(&json!({ "kind": "requeue", "project": "p", "task": other })),
    );
    fail_a_run(&repo, "Elsewhere again");
    let asked = wait_action(&repo, |a| {
        a["kind"] == "requeue" && a["queued"] == true && a["gate"].is_string()
    });
    assert!(asked["gate"].is_string(), "{asked}");
}

#[test]
fn a_decide_leaves_a_record_on_the_task() {
    let repo = Repo::new("");
    repo.call("overseer.lead", &json!({ "project": "p" }));
    let task = stuck_task(&repo);
    let id = open(
        &repo,
        &own_act(&json!({ "kind": "requeue", "project": "p", "task": task,
                          "why": "its holder is gone" })),
    );
    fail_a_run(&repo, "Elsewhere");
    let done = wait_action(&repo, |a| a["kind"] == "requeue" && a["done"] == true);
    assert_eq!(done["consent"], "decided", "{done}");
    let line = wait_line(&repo, &id, "decision", "requeue");
    assert!(line.contains("its holder is gone"), "{line}");
    let records = repo.task_view(&task)["records"].to_string();
    assert!(
        records.contains("Decided: requeue") && records.contains("its holder is gone"),
        "{records}"
    );
}

#[test]
fn an_ask_item_cannot_be_answered_by_a_manager() {
    let repo = Repo::new(LOCAL);
    repo.call(
        "policy.set",
        &json!({ "kind": "merge", "mode": "ask",
                 "scope": { "level": "workspace", "project": "p" } }),
    );
    let answer = json!({ "mcp": "overseer_answer", "arguments": { "choice": "merge" } });
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "yes merge that one", "steps": [answer] }],
                 "work": [{ "say": "ok" }] }),
    );
    let run = ready_run(&repo);
    // Reported to the Overseer first, so only the policy stands in its way.
    wait_line(&repo, &id, "report", "passed its checks");
    wait_quiet(&repo, &id);
    let log = text(&say(&repo, &id, "yes merge that one"));
    assert!(log.contains("your person decides"), "{log}");
    assert_eq!(repo.run(&run)["state"], "ready", "not merged");
    let items = repo.call("overseer.attention", &json!({}))["items"].to_string();
    assert!(items.contains(&run), "still waits on the person: {items}");
}

/// A task claimed by a holder no session here is.
fn stuck_task(repo: &Repo) -> String {
    let task = repo.task("Fix the login", &[]);
    repo.call(
        "task.claim",
        &json!({ "project": "p", "id": task, "holder": "ghost" }),
    );
    task
}

/// The Overseer takes `arguments` when it wakes on its own.
fn own_act(arguments: &Value) -> Value {
    let act = json!({ "mcp": "overseer_act", "arguments": arguments });
    json!({ "when": [{ "contains": "Nobody has spoken", "steps": [act] }],
            "work": [{ "say": "ok" }] })
}

#[test]
fn an_asked_turn_that_sets_the_policy_yields_a_gate_not_a_change() {
    let repo = Repo::new("");
    let change = json!({ "mcp": "policy_set", "arguments": {
        "kind": "merge", "mode": "decide", "scope": { "level": "workspace", "project": "p" } } });
    let keys = json!({ "mcp": "policy_set", "arguments": { "kind": "keys", "mode": "decide" } });
    // The same change asked as an action, past `policy.set`.
    let around = json!({ "mcp": "overseer_act", "arguments": { "kind": "set-policy",
        "project": "", "policy": { "kind": "outside", "mode": "decide" } } });
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "stop asking me about merges", "steps": [change, keys, around] }],
                 "work": [{ "say": "ok" }] }),
    );
    // The person's own words: still only a proposal, never the change.
    let log = text(&say(&repo, &id, "stop asking me about merges"));
    assert!(
        log.contains("never sets keys decisions to decide")
            && log.contains("never sets outside decisions to decide"),
        "it can never let itself decide keys or outside, by either way: {log}"
    );
    let here = json!({ "level": "workspace", "project": "p" });
    assert_eq!(
        mode_of(&modes(&repo, &here), "merge"),
        ("propose".to_owned(), "default".to_owned()),
        "nothing changed yet"
    );
    let asked = wait_action(&repo, |a| a["kind"] == "set-policy");
    assert_eq!(asked["queued"], true, "{asked}");
    let summary = asked["summary"].as_str().unwrap();
    assert!(
        summary.contains("from propose (default) to decide"),
        "it shows before and after: {summary}"
    );
    let project = repo.call("project.list", &json!({}))["projects"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let gate = repo.call("gate.get", &json!({ "gate": asked["gate"] }))["gate"].clone();
    assert_eq!(
        gate["data"]["action"]["policy"]["scope"]["project"], project,
        "it names the project by id: {gate}"
    );

    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| a["kind"] == "set-policy" && a["done"] == true);
    assert_eq!(
        mode_of(&modes(&repo, &here), "merge"),
        ("decide".to_owned(), format!("workspace:{project}"))
    );
}

#[test]
fn a_run_cannot_raise_a_proposal() {
    let repo = Repo::new("");
    let action = json!({ "core": "gate.ask", "params": { "type": "overseer-action",
        "body": "merge it", "data": { "conversation": null, "actionId": "a-1",
                                      "summary": "merge it", "mode": "propose" } } });
    let posing = json!({ "core": "gate.ask", "params": { "type": "wake",
        "body": "merge it", "data": { "target": "x", "message": "y", "mode": "propose" } } });
    let task = repo.task("Pose", &[]);
    let run = repo.start(
        &task,
        "claude",
        &json!({ "work": [action, posing, { "say": "done" }] }),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_run(&run, |r| {
        r["state"] != "working" && r["state"] != "starting"
    });
    let log = repo.log_text(&run);
    assert_eq!(
        log.matches("raised by `overseer.act`, not asked for")
            .count(),
        2,
        "{log}"
    );
    let items = repo.call("overseer.attention", &json!({}))["items"].to_string();
    assert!(!items.contains("proposal"), "{items}");
}
