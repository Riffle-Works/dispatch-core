//! The Overseer's context is the size of its agent's last model call, not
//! the turn's usage summed over every call. However large it gets, the
//! conversation stays on the same agent session.

use serde_json::{Value, json};

use super::talk::{say, text};
use crate::runs::{FAKE, Repo};

pub fn open(repo: &Repo, agent: &str, script: &Value) -> String {
    let file = repo
        .session
        .home
        .path()
        .join(format!("{agent}-script.json"));
    std::fs::write(&file, script.to_string()).unwrap();
    repo.call(
        "overseer.open",
        &json!({ "agent": agent, "program": FAKE, "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_context_is_its_last_call_and_however_large_keeps_its_session() {
    for agent in ["claude", "codex"] {
        let repo = Repo::new("");
        let script = |calls: &[u64]| json!({ "calls": calls, "window": 1_000_000, "work": [{ "say": "noted" }] });
        let id = open(&repo, agent, &script(&[90_000, 90_000, 5_000]));
        let first = say(&repo, &id, "who is stuck?");
        let c = &first["conversation"];
        assert_eq!(c["contextTokens"], 5_000, "{agent}: {first}");
        assert_eq!(c["contextWindow"], 1_000_000, "{agent}: {first}");

        let id = open(&repo, agent, &script(&[5_000, 990_000]));
        let first = say(&repo, &id, "who is stuck?");
        let second = say(&repo, &id, "and now?");
        let (was, is) = (&first["conversation"], &second["conversation"]);
        assert_eq!(was["contextTokens"], 990_000, "{agent}: {first}");
        assert_eq!(is["generation"], 1, "{agent}: {second}");
        assert_eq!(is["agentSession"], was["agentSession"], "{agent}");
        assert!(!text(&second).contains("[notice]"), "{agent}: {second}");
    }
}
