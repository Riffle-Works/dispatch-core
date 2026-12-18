//! The Overseer out of usage: it says so once, waits, and `overseer.retry`
//! resumes its session with what its person said.

use serde_json::json;

use super::talk::{open, say, text, wait_quiet};
use crate::runs::Repo;

#[test]
fn an_overseer_out_of_usage_waits_and_is_tried_again_in_its_session() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "fail": "You've hit your limit · resets 4pm (America/New_York)", "work": [] }),
    );
    let stopped = say(&repo, &id, "who is stuck?");
    let c = &stopped["conversation"];
    assert!(c["outOfUsage"]["resetsAtMs"].is_i64(), "{stopped}");
    assert!(c["outOfUsage"].get("retryAtMs").is_none(), "off by default");
    assert_eq!(
        c["turns"], 1,
        "the failed turn is counted, so the retry's terminal never takes its name: {stopped}"
    );
    assert!(
        !text(&stopped).contains("[error]"),
        "one banner, not an error line: {}",
        text(&stopped)
    );
    let session = c["agentSession"].as_str().unwrap().to_owned();

    let items = repo.call("overseer.attention", &json!({}))["items"].clone();
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item"] == id.as_str())
        .cloned()
        .unwrap_or_default();
    assert_eq!(item["kind"], "usage-limit", "{items}");
    assert_eq!(item["method"], "overseer.retry");
    assert!(
        item["todo"]
            .as_str()
            .unwrap()
            .starts_with("The Overseer ran out of usage (resets "),
        "{item}"
    );

    let file = repo.session.home.path().join("overseer-script.json");
    std::fs::write(
        file,
        json!({ "echoPrompt": true, "work": [{ "say": "back" }] }).to_string(),
    )
    .unwrap();
    repo.call("overseer.retry", &json!({ "conversation": id }));
    let back = wait_quiet(&repo, &id);
    let log = text(&back);
    assert!(
        log.contains("[assistant] prompt: who is stuck?"),
        "what its person said is heard: {log}"
    );
    assert!(log.contains("[assistant] back"), "{log}");
    assert!(back["conversation"].get("outOfUsage").is_none(), "{back}");
    assert_eq!(back["conversation"]["agentSession"], session.as_str());
    assert_eq!(back["conversation"]["turns"], 2, "{back}");
}

#[test]
fn an_overseer_signed_out_is_tried_again_in_a_turn_of_its_own() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "fail": "Not logged in · Please run /login", "work": [] }),
    );
    let stopped = say(&repo, &id, "who is stuck?");
    let c = &stopped["conversation"];
    assert_eq!(c["signedOut"], true, "{stopped}");
    assert_eq!(
        c["turns"], 1,
        "the failed turn is counted, so the retry's terminal never takes its name: {stopped}"
    );

    let file = repo.session.home.path().join("overseer-script.json");
    std::fs::write(file, json!({ "work": [{ "say": "back" }] }).to_string()).unwrap();
    repo.call("overseer.retry", &json!({ "conversation": id }));
    let back = wait_quiet(&repo, &id);
    assert!(text(&back).contains("[assistant] back"), "{}", text(&back));
    assert_eq!(back["conversation"]["signedOut"], false, "{back}");
    assert_eq!(back["conversation"]["turns"], 2, "{back}");
}

#[test]
fn trying_again_at_reset_is_off_until_its_person_turns_it_on() {
    let repo = Repo::new("");
    assert_eq!(
        repo.call("usage.settings", &json!({}))["retryAtReset"],
        false
    );
    let set = repo.call("usage.configure", &json!({ "retryAtReset": true }));
    assert_eq!(set["retryAtReset"], true);
    let id = open(
        &repo,
        &json!({ "fail": "You've hit your usage limit. Try again in 2 hours.", "work": [] }),
    );
    let stopped = say(&repo, &id, "who is stuck?");
    let out = &stopped["conversation"]["outOfUsage"];
    assert_eq!(out["retryAtMs"], out["resetsAtMs"], "{stopped}");
}
