//! `overseer.stuck` judges a run by where it stands: the Overseer requeues
//! what it lists, so a healthy run must not be on it.

use serde_json::{Value, json};

use crate::runs::Repo;
use crate::server::wait_until;
use crate::team_sessions::{call, team};

fn whys(listed: &Value) -> Vec<&str> {
    listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["why"].as_str().unwrap())
        .collect()
}

#[test]
fn a_run_at_work_or_waiting_to_merge_is_not_stuck() {
    let repo = Repo::new("");
    let bypass = json!({ "mode": "bypassPermissions" });
    let busy = json!({ "work": [{ "say": "on it" }, { "sleepMs": 60_000 }] });
    let done = json!({ "work": [{ "write": "a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let working = repo.start(&repo.task("Long", &[]), "claude", &busy, &bypass);
    let ready = repo.start(&repo.task("Short", &[]), "claude", &done, &bypass);
    repo.wait_run(&working, |r| {
        r["session"].is_string() && r["state"] == "working"
    });
    repo.wait_state(&ready, "ready");
    let listed = repo.call("overseer.stuck", &json!({}));
    assert!(whys(&listed).is_empty(), "{listed}");
}

#[test]
fn a_run_waiting_on_an_approval_is_blocked_on_a_person() {
    let repo = Repo::new("");
    let asks = json!({ "work": [
        { "tool": "Bash", "input": { "command": "make" }, "ask": true }] });
    let run = repo.start(&repo.task("Build", &[]), "claude", &asks, &json!({}));
    repo.wait_gate(&run);
    let listed = repo.call("overseer.stuck", &json!({}));
    assert_eq!(whys(&listed), ["its holder is blocked on a person"]);
}

#[test]
fn a_teammates_claim_is_not_stuck_because_this_core_cannot_see_its_holder() {
    let t = team();
    let tasks = t.bob.run(&["task", "list"]);
    let id = tasks["tasks"][0]["id"].as_str().unwrap();
    t.bob.run(&["task", "claim", id, "--holder", "r-0123abcd"]);
    wait_until("alice to see bob's claim", || {
        call(&t.alice, "events.subscribe", &json!({}))["claims"]
            .as_array()
            .is_some_and(|c| !c.is_empty())
    });
    let listed = call(&t.alice, "overseer.stuck", &json!({}));
    assert!(whys(&listed).is_empty(), "{listed}");
}
