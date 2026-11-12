//! The Overseer's context is the size of its agent's last model call, not
//! the turn's usage summed over every call: a short conversation with a
//! large cached prompt never rolls over, and a large last call does.

use serde_json::{Value, json};

use super::talk::{say, text};
use crate::runs::{FAKE, Repo};

fn open(repo: &Repo, agent: &str, calls: &[u64]) -> String {
    let file = repo.session.home.path().join(format!("{agent}-calls.json"));
    let script = json!({ "calls": calls, "work": [{ "say": "noted" }] });
    std::fs::write(&file, script.to_string()).unwrap();
    repo.call(
        "overseer.open",
        &json!({ "agent": agent, "program": FAKE, "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Two turns; the second's transcript.
fn two_turns(repo: &Repo, id: &str, context: u64) -> Value {
    let first = say(repo, id, "who is stuck?");
    assert_eq!(first["conversation"]["contextTokens"], context, "{first}");
    say(repo, id, "and now?")
}

#[test]
fn many_calls_summing_past_the_limit_do_not_roll_over_but_a_large_last_call_does() {
    for agent in ["claude", "codex"] {
        let repo = Repo::new("");
        // 185,000 summed over the turn, the last call 5,000.
        let id = open(&repo, agent, &[90_000, 90_000, 5_000]);
        let second = two_turns(&repo, &id, 5_000);
        assert_eq!(second["conversation"]["generation"], 1, "{agent}: {second}");
        assert!(!text(&second).contains("New context"), "{agent}");

        let id = open(&repo, agent, &[5_000, 5_000, 160_000]);
        let second = two_turns(&repo, &id, 160_000);
        assert_eq!(second["conversation"]["generation"], 2, "{agent}: {second}");
        assert!(text(&second).contains("New context"), "{agent}");
    }
}
