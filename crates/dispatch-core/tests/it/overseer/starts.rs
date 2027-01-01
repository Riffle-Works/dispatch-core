//! Asking to start a run on a task: a queued start says why it waits, is
//! asked once however often the Overseer asks, and closes when the task
//! gets a run or is finished, so an old yes never starts a second one.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::first::{fail_a_run, key_of, rescript, wait_action};
use super::talk::{open, say, text};
use crate::runs::{FAKE, Repo};

const NOTES: &str = "Keep the old API.";

/// A project whose `claude` is the fake.
fn repo() -> Repo {
    Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ))
}

/// The Overseer asking for a start, with `extra` beside the task.
fn start(task: &str, extra: &Value) -> Value {
    let mut arguments = json!({ "project": "p", "task": task });
    for (k, v) in extra.as_object().unwrap() {
        arguments[k] = v.clone();
    }
    json!({ "mcp": "overseer_dispatch", "arguments": arguments })
}

/// What the Overseer does when its person says "please act".
fn acting(steps: &[Value]) -> Value {
    json!({ "when": [{ "contains": "please act", "steps": steps }], "work": [{ "say": "ok" }] })
}

/// A conversation whose Overseer took `steps` on its person's words, and
/// what its transcript says.
fn acted(repo: &Repo, steps: &[Value]) -> (String, String) {
    let id = open(repo, &acting(steps));
    let log = text(&say(repo, &id, "please act"));
    (id, log)
}

/// It takes `steps` in one more turn on its person's words.
fn acts_again(repo: &Repo, id: &str, steps: &[Value]) -> String {
    rescript(repo, &acting(steps));
    text(&say(repo, id, "please act"))
}

fn actions(repo: &Repo) -> Vec<Value> {
    repo.call("overseer.actions", &json!({}))["actions"]
        .as_array()
        .unwrap()
        .clone()
}

fn queued(repo: &Repo) -> Vec<Value> {
    let mut all = actions(repo);
    all.retain(|a| a["state"] == "queued");
    all
}

fn runs_on(repo: &Repo, task: &str) -> Vec<Value> {
    let mut all = repo.call("run.list", &json!({ "all": true }))["runs"]
        .as_array()
        .unwrap()
        .clone();
    all.retain(|r| r["task"] == task);
    all
}

/// How many gates wait in Needs you.
fn gates(repo: &Repo) -> usize {
    repo.call("overseer.attention", &json!({}))["gates"]
        .as_array()
        .unwrap()
        .len()
}

fn closed(repo: &Repo, id: &Value) -> Value {
    wait_action(repo, |a| a["id"] == *id && a["state"] == "closed")
}

/// Approve `gate`, whether or not the core still takes an answer to it.
fn approve_late(repo: &Repo, gate: &Value) {
    let params = json!({ "gate": gate, "choice": "approve" }).to_string();
    repo.session.run(&["call", "gate.answer", &params]);
}

/// Change the scratch core's database while the core is stopped. The next
/// call starts it again.
fn offline(repo: &Repo, change: impl FnOnce(&rusqlite::Connection)) {
    assert!(repo.session.run(&["core", "stop"]).status.success());
    let deadline = Instant::now() + Duration::from_mins(1);
    while repo.session.socket().exists() {
        assert!(Instant::now() < deadline, "the core did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
    change(&rusqlite::Connection::open(repo.session.dir().join("machine.db")).unwrap());
}

/// Long enough for the worker to settle what was answered, twice over.
fn settled() {
    std::thread::sleep(Duration::from_secs(6));
}

#[test]
fn a_start_with_context_asks_and_says_why_and_without_it_goes_ahead() {
    let repo = repo();
    let task = repo.task("Fix the login", &[]);
    let (id, log) = acted(&repo, &[start(&task, &json!({ "context": NOTES }))]);
    let asked = queued(&repo).remove(0);
    assert_eq!(
        asked["reason"],
        "It carries your own notes, which your person must see first. Without `context`, their \
         words in this turn are enough.",
        "{asked}"
    );
    assert!(log.contains("Without `context`"), "it is told: {log}");
    assert!(asked["gate"].is_string(), "{asked}");
    assert!(runs_on(&repo, &task).is_empty(), "nothing started");

    acts_again(&repo, &id, &[start(&task, &json!({}))]);
    let done = wait_action(&repo, |a| a["state"] == "done");
    assert!(
        done["consent"]
            .as_str()
            .unwrap()
            .starts_with("asked in line"),
        "{done}"
    );
    assert_eq!(done["reason"], Value::Null, "it never waited: {done}");
    assert_eq!(runs_on(&repo, &task).len(), 1);
    // The start that waited is over: its task has its run.
    let old = closed(&repo, &asked["id"]);
    assert!(
        old["outcome"].as_str().unwrap().contains("run"),
        "it says why it closed: {old}"
    );
    assert_eq!(gates(&repo), 0);
}

#[test]
fn a_start_on_its_own_says_its_person_did_not_ask_for_it() {
    let repo = repo();
    let task = repo.task("Fix the login", &[]);
    repo.call(
        "policy.set",
        &json!({ "kind": "approach", "mode": "propose" }),
    );
    open(
        &repo,
        &json!({ "when": [{ "contains": "Nobody has spoken",
                            "steps": [start(&task, &json!({}))] }],
                 "work": [{ "say": "ok" }] }),
    );
    fail_a_run(&repo, "Elsewhere");
    let asked = wait_action(&repo, |a| a["gate"].is_string());
    assert!(
        asked["reason"]
            .as_str()
            .unwrap()
            .contains("did not ask for it in this turn"),
        "{asked}"
    );
}

#[test]
fn the_same_start_asked_again_is_the_one_waiting() {
    let repo = repo();
    let task = repo.task("Fix the login", &[]);
    let key = key_of(&repo, &task);
    let notes = json!({ "context": NOTES });
    // Twice in one turn; then by its key, naming the default agent.
    let (id, _) = acted(&repo, &[start(&task, &notes), start(&task, &notes)]);
    let first = queued(&repo);
    assert_eq!(first.len(), 1, "{first:?}");
    let log = acts_again(
        &repo,
        &id,
        &[start(
            &key,
            &json!({ "context": NOTES, "agent": "claude", "why": "again" }),
        )],
    );
    assert!(log.contains("already waiting"), "{log}");
    assert_eq!(queued(&repo), first, "the one waiting is as it was");
    assert_eq!(actions(&repo).len(), 1);
    assert_eq!(gates(&repo), 1);

    // One yes, one run.
    repo.call(
        "gate.answer",
        &json!({ "gate": first[0]["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| a["state"] == "done");
    assert_eq!(runs_on(&repo, &task).len(), 1);
}

#[test]
fn a_changed_start_replaces_the_one_waiting() {
    let repo = repo();
    let task = repo.task("Fix the login", &[]);
    let (id, _) = acted(&repo, &[start(&task, &json!({ "context": NOTES }))]);
    let first = queued(&repo).remove(0);
    let log = acts_again(
        &repo,
        &id,
        &[start(&task, &json!({ "context": "Drop the old API." }))],
    );
    assert!(log.contains("replaces the request"), "{log}");
    let old = closed(&repo, &first["id"]);
    assert!(
        old["outcome"].as_str().unwrap().contains("newer request"),
        "{old}"
    );
    let now = queued(&repo);
    assert_eq!(now.len(), 1, "{now:?}");
    assert_ne!(now[0]["gate"], first["gate"]);
    assert_eq!(gates(&repo), 1);

    // Only the core itself closes a gate as no longer needed.
    repo.refused(
        "gate.answer",
        &json!({ "gate": now[0]["gate"], "choice": "deny", "withdrawn": "not needed" }),
    );
    assert_eq!(gates(&repo), 1, "it still waits");

    // A yes to the old one covers nothing.
    let late = repo.refused(
        "gate.answer",
        &json!({ "gate": first["gate"], "choice": "approve" }),
    );
    assert!(late.contains("withdrawn"), "{late}");
    settled();
    assert_eq!(runs_on(&repo, &task).len(), 0);

    // Another model is another request too.
    acts_again(
        &repo,
        &id,
        &[start(
            &task,
            &json!({ "context": "Drop the old API.", "model": "haiku" }),
        )],
    );
    closed(&repo, &now[0]["id"]);
    let last = queued(&repo);
    assert_eq!(last.len(), 1, "{last:?}");
    repo.call(
        "gate.answer",
        &json!({ "gate": last[0]["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| a["id"] == last[0]["id"] && a["state"] == "done");
    let runs = runs_on(&repo, &task);
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["context"], "Drop the old API.");
    assert_eq!(runs[0]["model"], "haiku");
}

/// The session that asked is forgotten a day after its turn ends; what it
/// asked still waits, and is still answered, replaced and closed.
#[test]
fn a_start_outlives_the_session_that_asked_it() {
    let repo = repo();
    let notes = json!({ "context": NOTES });
    let tasks: Vec<String> = ["Changed", "Finished", "Approved"]
        .iter()
        .map(|t| repo.task(t, &[]))
        .collect();
    let asks: Vec<Value> = tasks.iter().map(|t| start(t, &notes)).collect();
    let (id, _) = acted(&repo, &asks);
    let asked = queued(&repo);
    assert_eq!(asked.len(), 3, "{asked:?}");
    let gate = repo.call("gate.get", &json!({ "gate": asked[0]["gate"] }));
    let from = gate["gate"]["from"].as_str().unwrap();
    let session = from.rsplit_once('/').unwrap().1;
    // It ends with the core, and is forgotten a day later.
    offline(&repo, |db| {
        let gone = db.execute("DELETE FROM sessions WHERE id = ?1", [session]);
        assert_eq!(gone.unwrap(), 1);
    });

    repo.call(
        "task.set",
        &json!({ "project": "p", "id": tasks[1], "status": "done" }),
    );
    closed(&repo, &asked[1]["id"]);
    acts_again(
        &repo,
        &id,
        &[start(&tasks[0], &json!({ "context": "Drop the old API." }))],
    );
    closed(&repo, &asked[0]["id"]);
    repo.call(
        "gate.answer",
        &json!({ "gate": asked[2]["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| a["id"] == asked[2]["id"] && a["state"] == "done");
    assert_eq!(runs_on(&repo, &tasks[2]).len(), 1);
    assert_eq!(gates(&repo), 1, "the changed one waits");
}

#[test]
fn a_late_yes_never_starts_a_second_run() {
    let repo = repo();
    let notes = json!({ "context": NOTES });
    let (ran, done) = (repo.task("It ran", &[]), repo.task("It is done", &[]));
    acted(&repo, &[start(&ran, &notes), start(&done, &notes)]);
    let asked = queued(&repo);
    assert_eq!(asked.len(), 2, "{asked:?}");

    // One task's run started and is over already; the other is finished.
    // Their yes comes before or after the core closed them: nothing starts.
    let run = repo.start(
        &ran,
        "claude",
        &json!({ "fail": "boom", "work": [] }),
        &json!({}),
    );
    repo.wait_state(&run, "failed");
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": done, "status": "done" }),
    );
    for a in &asked {
        approve_late(&repo, &a["gate"]);
    }
    for a in &asked {
        closed(&repo, &a["id"]);
    }
    settled();
    assert_eq!(runs_on(&repo, &ran).len(), 1);
    assert_eq!(runs_on(&repo, &done).len(), 0);
    let finished = closed(&repo, &asked[1]["id"]);
    assert!(
        finished["outcome"].as_str().unwrap().contains("finished"),
        "{finished}"
    );
    assert_eq!(gates(&repo), 0);
}

#[test]
fn repeats_an_older_core_left_are_closed_and_none_is_approved() {
    let repo = repo();
    let tasks: Vec<String> = ["One", "Two", "Three"]
        .iter()
        .map(|t| repo.task(t, &[]))
        .collect();
    let other = json!({ "context": "Something else." });
    let notes = json!({ "context": NOTES });
    acted(
        &repo,
        &[
            start(&tasks[0], &notes),
            start(&tasks[1], &notes),
            start(&tasks[2], &other),
        ],
    );
    let asked = queued(&repo);
    assert_eq!(asked.len(), 3, "{asked:?}");
    // As an older core left them: all three on the first task.
    offline(&repo, |db| {
        db.execute(
            "UPDATE overseer_actions SET params = json_set(params, '$.task', ?1)",
            [&tasks[0]],
        )
        .unwrap();
    });

    let repeat = closed(&repo, &asked[1]["id"]);
    assert!(
        repeat["outcome"]
            .as_str()
            .unwrap()
            .contains("already waiting"),
        "{repeat}"
    );
    closed(&repo, &asked[0]["id"]);
    settled();
    let left = queued(&repo);
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0]["id"], asked[2]["id"], "the newest wording waits");
    assert_eq!(gates(&repo), 1);
    for t in &tasks {
        assert!(runs_on(&repo, t).is_empty(), "nothing was approved");
    }
}

/// The core stopped after an approved start made its run, before it noted
/// so: the run is reported, and no second one starts. Another run on the
/// task is never taken for the approved one.
#[test]
fn an_approved_start_cut_short_by_a_restart_reports_its_run() {
    let repo = repo();
    let task = repo.task("Fix the login", &[]);
    acted(&repo, &[start(&task, &json!({ "context": NOTES }))]);
    let asked = queued(&repo).remove(0);
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    wait_action(&repo, |a| a["id"] == asked["id"] && a["state"] == "done");
    let run = runs_on(&repo, &task).remove(0)["id"].clone();
    let forget = "UPDATE overseer_actions SET state = 'queued', outcome = NULL, made = NULL";

    offline(&repo, |db| {
        db.execute(forget, []).unwrap();
    });
    let done = wait_action(&repo, |a| a["id"] == asked["id"] && a["state"] != "queued");
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["runs"], json!([run]), "{done}");

    offline(&repo, |db| {
        db.execute(forget, []).unwrap();
        db.execute(
            "UPDATE overseer_actions SET params = json_set(params, '$.context', 'Other notes.')",
            [],
        )
        .unwrap();
    });
    let other = closed(&repo, &asked["id"]);
    assert_eq!(
        other["runs"],
        json!([]),
        "not the run it asked for: {other}"
    );
    assert_eq!(runs_on(&repo, &task).len(), 1);
}

/// A yes that cannot be checked is refused and said, never kept to start a
/// run once the settings are fixed.
#[test]
fn an_approval_that_cannot_be_checked_fails_at_once() {
    let repo = repo();
    let task = repo.task("Fix the login", &[]);
    acted(&repo, &[start(&task, &json!({ "context": NOTES }))]);
    let asked = queued(&repo).remove(0);
    let config = repo.dir.join(".dispatch/config.yml");
    let good = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, "runner: [\n").unwrap();
    repo.call(
        "gate.answer",
        &json!({ "gate": asked["gate"], "choice": "approve" }),
    );
    let failed = wait_action(&repo, |a| a["id"] == asked["id"] && a["state"] != "queued");
    assert_eq!(failed["state"], "failed", "{failed}");
    std::fs::write(&config, good).unwrap();
    settled();
    assert_eq!(runs_on(&repo, &task).len(), 0);
}
