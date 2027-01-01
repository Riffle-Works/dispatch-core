//! The Overseer doing what its person can about work: editing a task,
//! messaging a run, sending as its person. Each is taken on the person's
//! words, asks first on the Overseer's own initiative, and is taken under a
//! grant; what speaks for the person carries a label. Every agent is the
//! fake.

use serde_json::{Value, json};
use terminals::platform::Canonical as _;

use super::first::{fail_a_run, key_of, wait_action, wait_turns};
use super::talk::{open, say, text, wait_quiet};
use crate::runs::{FAKE, Repo};

fn repo() -> Repo {
    Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ))
}

/// Give the conversation a new script (each turn reads the file).
fn rescript(repo: &Repo, script: &Value) {
    let file = repo.session.home.path().join("overseer-script.json");
    std::fs::write(&file, script.to_string()).unwrap();
}

/// The Overseer calls `tool` with `arguments` when the person says
/// `words`, and `woken` when it wakes on its own.
fn script(tool: &str, words: &str, arguments: &Value, woken: &Value) -> Value {
    json!({ "when": [
        { "contains": "Nobody has spoken", "steps": [{ "mcp": tool, "arguments": woken }] },
        { "contains": words, "steps": [{ "mcp": tool, "arguments": arguments }] },
    ], "work": [{ "say": "ok" }] })
}

fn rev(repo: &Repo, task: &str, field: &str) -> u64 {
    repo.task_view(task)["revs"][field].as_u64().unwrap()
}

#[test]
fn the_overseer_edits_a_task_on_words_asks_on_its_own_and_never_overwrites_a_newer_change() {
    let repo = repo();
    // Editing a task is the Overseer's to decide by default; this person
    // wants it proposed.
    repo.call("policy.set", &json!({ "kind": "split", "mode": "propose" }));
    let task = repo.task("Fix the login", &[]);
    let edit = |edit: Value| json!({ "project": "p", "task": task, "edit": edit });
    let rename = edit(json!({ "title": "Fix the login form",
                              "base": { "title": rev(&repo, &task, "title") } }));
    let raise = edit(json!({ "priority": "high",
                             "base": { "priority": rev(&repo, &task, "priority") } }));
    let id = open(
        &repo,
        &script("overseer_edit_task", "rename it", &rename, &raise),
    );

    // The person's own words: taken at once.
    let log = text(&say(&repo, &id, "rename it to say form"));
    assert!(log.contains(r#""consent":"asked in line 1""#), "{log}");
    assert_eq!(
        repo.task_view(&task)["fields"]["title"],
        "Fix the login form"
    );

    // On its own: it asks, and the gate shows exactly what changes.
    fail_a_run(&repo, "Elsewhere");
    let asked = wait_action(&repo, |a| {
        a["kind"] == "edit-task" && a["queued"] == true && a["gate"].is_string()
    });
    let gate = asked["gate"].as_str().unwrap().to_owned();
    let body = asked["summary"].clone();
    assert!(
        body.as_str().unwrap().contains(&format!(
            "edit {} Fix the login form: priority to high",
            key_of(&repo, &task)
        )),
        "{body}"
    );
    assert_ne!(repo.task_view(&task)["fields"]["priority"], "high");
    wait_quiet(&repo, &id);

    // Someone changes the priority while it waits; approving the stale
    // edit refuses it whole instead of overwriting theirs.
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": task, "priority": "low" }),
    );
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    let refused = wait_action(&repo, |a| {
        a["kind"] == "edit-task" && a["state"] == "failed"
    });
    assert!(
        refused["outcome"]
            .as_str()
            .unwrap()
            .contains("changed since the Overseer read it (priority)"),
        "{refused}"
    );
    assert_eq!(repo.task_view(&task)["fields"]["priority"], "low");

    // Under a grant: taken at once, on its own.
    let label = edit(json!({ "labels": ["auth"],
                             "base": { "labels": rev(&repo, &task, "labels") } }));
    rescript(
        &repo,
        &script("overseer_edit_task", "rename it", &rename, &label),
    );
    repo.call(
        "overseer.grant",
        &json!({ "kind": "edit-task", "minutes": 10 }),
    );
    fail_a_run(&repo, "Again");
    let granted = wait_action(&repo, |a| {
        a["kind"] == "edit-task" && a["consent"] == "grant"
    });
    assert_eq!(granted["state"], "done", "{granted}");
    assert_eq!(repo.task_view(&task)["fields"]["labels"], json!(["auth"]));
    wait_quiet(&repo, &id);
}

/// A run that waits on a gate, then reads its mail: live, with a session
/// that mail reaches. Its id and its session's address.
fn held_run(repo: &Repo) -> (String, String) {
    let task = repo.task("Write the docs", &[]);
    let run = repo.start(
        &task,
        "claude",
        &json!({ "work": [
            { "tool": "Bash", "input": { "command": "ls" }, "ask": true },
            { "mcp": "inbox_read", "arguments": {} },
        ] }),
        &json!({}),
    );
    repo.wait_gate(&run);
    let session = repo.run(&run)["session"].clone();
    let address = repo.call("session.get", &json!({ "session": session }))["address"]
        .as_str()
        .unwrap()
        .to_owned();
    (run, address)
}

fn inbox(repo: &Repo, address: &str) -> Vec<Value> {
    repo.call("message.inbox", &json!({ "recipient": address }))["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["message"].clone())
        .collect()
}

#[test]
fn a_message_from_the_overseer_reaches_the_runs_agent_labelled() {
    let repo = repo();
    // Messaging a run is the Overseer's to decide by default; this person
    // wants it proposed.
    repo.call(
        "policy.set",
        &json!({ "kind": "send-back", "mode": "propose" }),
    );
    let id = open(&repo, &json!({ "work": [{ "say": "noted" }] }));
    let (run, address) = held_run(&repo);
    // The run's gate woke the Overseer once; let that turn end.
    wait_turns(&repo, &id, 1);
    let message = |body: &str| json!({ "project": "p", "run": run, "body": body });
    rescript(
        &repo,
        &script(
            "overseer_message_run",
            "tell the run",
            &message("Please also update the README"),
            &message("A note of my own"),
        ),
    );

    let log = text(&say(&repo, &id, "tell the run to update the README too"));
    assert!(log.contains(r#""consent":"asked in line"#), "{log}");

    // On its own it asks; under a grant it goes.
    fail_a_run(&repo, "Elsewhere");
    let asked = wait_action(&repo, |a| {
        a["kind"] == "message-run" && a["queued"] == true && a["gate"].is_string()
    });
    assert!(
        asked["summary"]
            .as_str()
            .unwrap()
            .contains("labelled as from your Overseer: «A note of my own»"),
        "{asked}"
    );
    wait_quiet(&repo, &id);
    assert_eq!(
        inbox(&repo, &address).len(),
        1,
        "only the person's ask went"
    );
    repo.call(
        "overseer.grant",
        &json!({ "kind": "message-run", "minutes": 10 }),
    );
    fail_a_run(&repo, "Again");
    wait_action(&repo, |a| {
        a["kind"] == "message-run" && a["consent"] == "grant"
    });
    wait_quiet(&repo, &id);

    // The agent reads both, each labelled as its person's Overseer's.
    let gate = repo.wait_gate(&run);
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    repo.wait_run(&run, |r| {
        !matches!(r["state"].as_str(), Some("starting" | "working"))
    });
    let log = repo.log_text(&run);
    let said = log
        .lines()
        .find(|l| l.contains("inbox_read said:"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(
        said.contains("Sent by") && said.contains("Overseer] Please also update the README"),
        "{said}"
    );
    assert!(said.contains("Overseer] A note of my own"), "{said}");
}

#[test]
fn mail_sent_as_the_person_carries_the_overseers_label_and_its_consent() {
    let repo = repo();
    // Speaking as the person asks them by default; this person lets
    // their words, or a grant, cover it.
    repo.call(
        "policy.set",
        &json!({ "kind": "outside", "mode": "propose" }),
    );
    let id = open(&repo, &json!({ "work": [{ "say": "noted" }] }));
    let (_, address) = held_run(&repo);
    wait_turns(&repo, &id, 1);
    repo.call(
        "channel.join",
        &json!({ "channel": "backend", "member": address }),
    );
    let send = |body: &str| json!({ "project": "p", "to": ["channel:backend"], "body": body });
    rescript(
        &repo,
        &script(
            "overseer_send_as_person",
            "tell backend",
            &send("The API freeze starts Monday"),
            &send("Unasked news"),
        ),
    );

    let log = text(&say(&repo, &id, "tell backend the freeze starts Monday"));
    assert!(log.contains(r#""done":true"#), "{log}");
    let got = inbox(&repo, &address);
    assert_eq!(got.len(), 1, "{got:?}");
    let person = got[0]["from"]
        .as_str()
        .unwrap()
        .trim_start_matches("human:");
    assert_eq!(
        got[0]["body"],
        format!("[Sent by {person}'s Overseer] The API freeze starts Monday")
    );
    assert_eq!(got[0]["data"]["sentBy"], format!("{person}'s Overseer"));
    assert!(
        got[0]["data"]["overseer"]["consent"]
            .as_str()
            .unwrap()
            .starts_with("asked in line"),
        "{got:?}"
    );

    // Speaking for the person on its own initiative asks first.
    fail_a_run(&repo, "Elsewhere");
    wait_action(&repo, |a| {
        a["kind"] == "send-as-person" && a["queued"] == true && a["gate"].is_string()
    });
    wait_quiet(&repo, &id);
    assert_eq!(inbox(&repo, &address).len(), 1, "nothing unasked went out");

    // Under a grant it goes, and says so.
    repo.call(
        "overseer.grant",
        &json!({ "kind": "send-as-person", "minutes": 10 }),
    );
    fail_a_run(&repo, "Again");
    wait_action(&repo, |a| {
        a["kind"] == "send-as-person" && a["consent"] == "grant"
    });
    let got = inbox(&repo, &address);
    let granted = got
        .iter()
        .find(|m| m["body"].as_str().unwrap().ends_with("Unasked news"))
        .unwrap_or_else(|| panic!("{got:?}"));
    assert_eq!(granted["data"]["overseer"]["consent"], "grant");
}

#[test]
fn the_overseer_sends_a_run_back_on_its_persons_word_and_asks_on_its_own() {
    let repo = Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n\
         verifySteps:\n  - name: has-a\n    command: test -f src/a.txt\n"
    ));
    // Sending back is the Overseer's to decide by default; this person
    // wants it proposed.
    repo.call(
        "policy.set",
        &json!({ "kind": "send-back", "mode": "propose" }),
    );
    let task = repo.task("Add b", &[]);
    let back = json!({ "project": "p", "run": "RUN", "why": "src/a.txt is missing" });
    let id = open(&repo, &json!({ "work": [{ "say": "noted" }] }));
    let work = json!({
        "work": [{ "write": "src/b.txt", "content": "b\n" }, { "commit": "Add b" }],
        "when": [{ "contains": "You are sent back", "steps": [
            { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" },
        ] }],
    });
    let run = repo.start(
        &task,
        "claude",
        &work,
        &json!({ "mode": "bypassPermissions" }),
    );
    let back: Value = serde_json::from_str(&back.to_string().replace("RUN", &run)).unwrap();
    rescript(
        &repo,
        &script("overseer_send_back", "send it back", &back, &back),
    );
    repo.wait_state(&run, "checks-failed");

    // Woken by the flag, on its own: it asks, and nothing is resumed.
    let asked = wait_action(&repo, |a| {
        a["kind"] == "send-back" && a["queued"] == true && a["gate"].is_string()
    });
    assert!(
        asked["summary"].as_str().unwrap().contains(&format!(
            "send the run on {} Add b back to its agent",
            key_of(&repo, &task)
        )),
        "{asked}"
    );
    wait_quiet(&repo, &id);
    assert_eq!(repo.run(&run)["state"], "checks-failed");

    // The person's own words: taken at once.
    let log = text(&say(&repo, &id, "send it back to add a"));
    assert!(log.contains(r#""consent":"asked in line"#), "{log}");
    let after = repo.wait_state(&run, "ready");
    assert_eq!(after["round"], 1);
    assert!(
        repo.log_text(&run)
            .contains("sent back: src/a.txt is missing")
    );
}

#[test]
fn the_overseer_adds_a_project_on_words_and_asks_on_its_own() {
    let repo = repo();
    let (asked_for, own_idea) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let id = open(
        &repo,
        &script(
            "overseer_add_project",
            "add loggit",
            &json!({ "folder": asked_for.path(), "name": "loggit" }),
            &json!({ "folder": own_idea.path(), "name": "extra" }),
        ),
    );
    let names = || {
        let listed = repo.call("project.list", &json!({}));
        let all = listed["projects"].as_array().unwrap();
        all.iter()
            .map(|p| p["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    // The person's own words: added at once, and nothing written there.
    let log = text(&say(&repo, &id, "add loggit"));
    assert!(log.contains("loggit is a project now"), "{log}");
    assert!(names().contains(&"loggit".to_owned()));
    assert_eq!(std::fs::read_dir(asked_for.path()).unwrap().count(), 0);

    // On its own: it asks, showing the whole folder.
    fail_a_run(&repo, "Elsewhere");
    let asked = wait_action(&repo, |a| {
        a["kind"] == "add-project" && a["queued"] == true && a["gate"].is_string()
    });
    let path = own_idea.path().canonical().unwrap();
    let body = asked["summary"].as_str().unwrap();
    assert!(body.contains(path.to_str().unwrap()), "{body}");
    assert!(!names().contains(&"extra".to_owned()));
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| {
        a["kind"] == "add-project" && a["summary"] == body && a["done"] == true
    });
    assert!(names().contains(&"extra".to_owned()));
}
