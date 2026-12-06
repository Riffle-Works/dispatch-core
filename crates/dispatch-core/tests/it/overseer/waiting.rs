//! A turn stopped on a gate says it waits on its person, naming the gate,
//! and `overseer.say --wait` answers when the turn is over or stops on one.

use std::time::Duration;

use serde_json::json;

use super::end::call_within;
use super::talk::{open, wait_quiet};
use crate::runs::Repo;

fn script() -> serde_json::Value {
    json!({ "when": [
        { "contains": "label yourself", "steps": [
            { "mcp": "session_label", "arguments": { "label": "planning" }, "ask": true },
            { "say": "labelled" },
        ] },
        { "contains": "how are you", "steps": [{ "say": "fine" }] },
    ] })
}

#[test]
fn a_turn_on_a_gate_waits_on_it_and_say_wait_answers_with_the_gate_or_the_reply() {
    let repo = Repo::new("");
    let id = open(&repo, &script());

    let said = call_within(
        &repo,
        Duration::from_mins(1),
        "overseer.say",
        &json!({ "conversation": id, "text": "label yourself", "wait": true }),
    );
    assert_eq!(said["state"], "waiting", "{said:#}");
    let gate = said["waitingOn"].as_str().expect("the gate it waits on");
    assert_eq!(said["gate"]["gate"]["id"], gate, "{said:#}");
    assert!(said["reply"].is_null(), "{said:#}");

    let seen = repo.call("overseer.conversation", &json!({ "conversation": id }));
    assert_eq!(seen["conversation"]["state"], "waiting", "{seen:#}");
    assert_eq!(seen["conversation"]["waitingOn"], gate);

    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    let after = wait_quiet(&repo, &id);
    assert_eq!(after["conversation"]["state"], "idle", "{after:#}");
    assert!(after["conversation"]["waitingOn"].is_null(), "{after:#}");

    let said = call_within(
        &repo,
        Duration::from_mins(1),
        "overseer.say",
        &json!({ "conversation": id, "text": "how are you", "wait": true }),
    );
    assert_eq!(said["state"], "idle", "{said:#}");
    assert_eq!(said["reply"], "fine", "{said:#}");
    assert!(said["gate"].is_null(), "{said:#}");
}
