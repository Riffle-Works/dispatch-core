//! The policy table: for each kind of decision, whether a manager decides,
//! proposes or asks; enforced in core, whatever the agent tries.

use serde_json::{Value, json};

use super::first::{fail_a_run, wait_action, wait_line};
use super::talk::{open, say, text, wait_quiet};
use crate::runs::Repo;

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

#[test]
fn an_overseer_merge_under_propose_becomes_a_proposal_and_merges_on_yes() {
    let repo = Repo::new(LOCAL);
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    // The run stops on a gate, so its id is known before it is ready.
    let task = repo.task("Add a", &[]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "mkdir -p src && echo a > src/a.txt" }, "ask": true },
        { "commit": "Add a" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    let gate = repo.wait_gate(&run);
    wait_quiet(&repo, &id);
    // On its own (no line of the person's), the Overseer merges the run.
    let file = repo.session.home.path().join("overseer-script.json");
    let merge = json!({ "core": "run.merge", "params": { "run": run } });
    std::fs::write(
        &file,
        json!({ "when": [{ "contains": "Nobody has spoken", "steps": [merge] }],
                "work": [{ "say": "ok" }] })
        .to_string(),
    )
    .unwrap();
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    repo.wait_state(&run, "ready");

    let proposed = wait_action(&repo, |a| a["kind"] == "merge" && a["queued"] == true);
    let items = repo.call("overseer.attention", &json!({}))["items"].clone();
    let proposal = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "proposal")
        .unwrap_or_else(|| panic!("no proposal in Needs you: {items}"));
    assert_eq!(proposal["item"], proposed["gate"], "{proposal}");
    assert_eq!(repo.run(&run)["state"], "ready", "nothing merged yet");

    repo.call(
        "gate.answer",
        &json!({ "gate": proposed["gate"], "choice": "approve" }),
    );
    let done = wait_action(&repo, |a| a["kind"] == "merge" && a["done"] == true);
    assert_eq!(done["consent"], "gate", "{done}");
    repo.wait_state(&run, "landed");
}

#[test]
fn the_persons_own_words_satisfy_a_proposal() {
    let repo = Repo::new(LOCAL);
    let run = ready_run(&repo);
    let merge = json!({ "core": "run.merge", "params": { "run": run } });
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "please merge", "steps": [merge] }],
                 "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "please merge");
    let done = wait_action(&repo, |a| a["kind"] == "merge" && a["done"] == true);
    assert!(
        done["consent"]
            .as_str()
            .unwrap()
            .starts_with("asked in line"),
        "{done}"
    );
    repo.wait_state(&run, "landed");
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
    let asked = wait_action(&repo, |a| a["kind"] == "requeue" && a["queued"] == true);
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
