//! Step 1: talking to the Overseer, and step 11: what it spends.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::runs::{FAKE, Repo};

/// Open a conversation whose agent is the fake Claude Code playing `script`.
pub fn open(repo: &Repo, script: &Value) -> String {
    let file = repo.session.home.path().join("overseer-script.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let c = repo.call(
        "overseer.open",
        &json!({ "agent": "claude", "program": FAKE, "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    );
    c["id"].as_str().unwrap().to_owned()
}

/// Say something and wait (up to a minute) until no turn is running.
pub fn say(repo: &Repo, id: &str, text: &str) -> Value {
    repo.call("overseer.say", &json!({ "conversation": id, "text": text }));
    wait_quiet(repo, id)
}

pub fn wait_quiet(repo: &Repo, id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
        if !matches!(
            t["conversation"]["state"].as_str(),
            Some("thinking" | "waiting")
        ) {
            return t;
        }
        assert!(Instant::now() < deadline, "timed out; it is {t:#}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Every line of a transcript, as `[role] text`.
pub fn text(transcript: &Value) -> String {
    transcript["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            format!(
                "[{}] {}",
                l["role"].as_str().unwrap(),
                l["text"].as_str().unwrap()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_conversation_resumes_its_agent_session_each_turn() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "echoPrompt": true, "work": [{ "say": "noted" }] }),
    );
    let first = say(&repo, &id, "who is stuck?");
    let log = text(&first);
    assert!(log.contains("[user] who is stuck?"), "{log}");
    assert!(
        log.contains("[assistant] prompt: You are this machine's Dispatch Overseer"),
        "a fresh session starts with the Overseer's instructions: {log}"
    );
    assert!(log.contains("[assistant] noted"), "{log}");
    let session = first["conversation"]["agentSession"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(session.starts_with("fake-session-"), "{first}");

    let second = say(&repo, &id, "and now?");
    let log = text(&second);
    assert!(
        log.contains("[assistant] prompt: and now?"),
        "a resumed turn says only what is new: {log}"
    );
    assert_eq!(second["conversation"]["agentSession"], session.as_str());
    assert_eq!(second["conversation"]["generation"], 1);
    assert_eq!(second["conversation"]["turns"], 2);
}

#[test]
fn a_question_keeps_the_answers_it_suggests_off_its_words() {
    let repo = Repo::new("");
    let asks = "Two are ready. Start them?\n\n<replies>\nStart both\nOnly LOG-1\n</replies>";
    let id = open(&repo, &json!({ "work": [{ "say": asks }] }));
    let said = say(&repo, &id, "what is ready?");
    let line = said["lines"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(line["text"], "Two are ready. Start them?", "{line}");
    assert_eq!(line["replies"], json!(["Start both", "Only LOG-1"]));
}

#[test]
fn a_long_conversation_continues_from_a_recap_and_old_grants_end() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "echoPrompt": true, "tokens": 160_000, "work": [{ "say": "noted" }] }),
    );
    repo.call(
        "overseer.grant",
        &json!({ "kind": "dispatch", "minutes": 60, "conversation": id }),
    );
    repo.call("overseer.grant", &json!({ "kind": "split", "minutes": 60 }));
    let first = say(&repo, &id, "remember the login task");
    assert_eq!(first["conversation"]["contextTokens"], 160_000);

    let second = say(&repo, &id, "what was it?");
    let log = text(&second);
    let told = "[notice] The Overseer will ask you again before it starts a run.";
    assert_eq!(log.matches("[notice]").count(), 1, "{log}");
    assert!(log.contains(told), "{log}");
    let echoed = second["lines"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|l| l["text"].as_str().unwrap().starts_with("prompt:"))
        .unwrap()["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        echoed.contains("You are this machine's Dispatch Overseer"),
        "{echoed}"
    );
    assert!(
        echoed.contains("Person: remember the login task"),
        "{echoed}"
    );
    assert!(echoed.contains("You: noted"), "{echoed}");
    assert!(
        echoed.ends_with("Your person now says:\nwhat was it?"),
        "{echoed}"
    );
    assert_eq!(second["conversation"]["generation"], 2);
    let first_session = first["conversation"]["agentSession"].as_str().unwrap();
    assert_ne!(
        second["conversation"]["agentSession"].as_str().unwrap(),
        first_session,
        "a fresh agent session"
    );
    let grants = repo.call("overseer.grants", &json!({}))["grants"].clone();
    assert!(
        grants.get("dispatch").is_none(),
        "the conversation's grant ended: {grants}"
    );
    assert!(
        grants.get("split").is_some(),
        "a standing grant stays: {grants}"
    );
    // It rolls over again, with no grants left to end.
    let third = say(&repo, &id, "and then?");
    assert_eq!(third["conversation"]["generation"], 3);
    assert_eq!(text(&third).matches("[notice]").count(), 1, "said once");
}

#[test]
fn a_rollover_with_no_grants_shows_nothing_and_goes_on_knowing_the_open_work() {
    let repo = Repo::new("");
    let make = json!({ "mcp": "overseer_create_task",
        "arguments": { "project": "p", "title": "Login page" } });
    let id = open(
        &repo,
        &json!({ "echoPrompt": true, "tokens": 160_000, "when": [
            { "contains": "continues from an earlier session", "steps": [{ "say": "on it" }] },
            { "contains": "please make it", "steps": [make, { "say": "made" }] },
        ] }),
    );
    say(&repo, &id, "please make it");
    let second = say(&repo, &id, "go on");
    assert_eq!(second["conversation"]["generation"], 2, "{second}");
    let log = text(&second);
    assert!(!log.contains("[notice]"), "{log}");
    let recap = &log[log.find("continues from an earlier").expect(&log)..];
    assert!(
        recap.contains("not finished") && recap.contains("Login page (task t-"),
        "{recap}"
    );
    assert!(recap.contains("): ready"), "{recap}");
    let logged = repo.session.log();
    assert!(
        logged.contains(&format!(
            "overseer {id}: session 2 starts from a recap: 160000"
        )),
        "the log keeps a record: {logged}"
    );
}

#[test]
fn only_the_overseers_session_reads_across_projects() {
    let repo = Repo::new("");
    let task = repo.task("Fix the login", &[]);
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "overseer_stuck", "arguments": {} },
            { "mcp": "task_get", "arguments": { "project": "p", "id": task } },
        ] }),
    );
    let log = text(&say(&repo, &id, "look around"));
    assert!(
        log.contains(r#"[assistant] overseer_stuck said: {"items":[]}"#),
        "{log}"
    );
    assert!(
        log.contains("task_get said: {") && log.contains("Fix the login"),
        "{log}"
    );

    // Any other session, a hand-driven one here, is refused the reads.
    let (_, token) = repo.session.token_terminal_in(Some(&repo.dir));
    let out = repo
        .session
        .run_as(&token, &["call", "overseer.stuck", "{}"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("the Overseer's own session"), "{err}");
    // And the operator is not the Overseer's session.
    let err = repo.refused("overseer.hello", &json!({}));
    assert!(err.contains("only the Overseer's own session"), "{err}");
}

#[test]
fn an_overseer_past_its_cap_says_so_once_and_keeps_thinking() {
    let repo = Repo::new("");
    repo.call("overseer.cap", &json!({ "usd": 0.05 }));
    let id = open(
        &repo,
        &json!({ "cost": 0.1, "work": [{ "say": "thinking hard" }] }),
    );
    let first = say(&repo, &id, "plan the week");
    assert_eq!(first["conversation"]["state"], "idle", "{first}");
    let log = text(&first);
    assert!(
        log.contains("[notice] The Overseer has spent $0.10, past its $0.05 spend warning"),
        "{log}"
    );
    let cost = repo.call("overseer.cost", &json!({}));
    assert!(
        (cost["spentUsd"].as_f64().unwrap() - 0.1).abs() < 1e-9,
        "{cost}"
    );
    assert_eq!(cost["capUsd"], 0.05);

    // Past its cap, it thinks again, and the notice is not repeated.
    let again = say(&repo, &id, "still there?");
    assert_eq!(again["conversation"]["state"], "idle", "{again}");
    assert_eq!(again["conversation"]["turns"], 2, "a new turn: {again}");
    let log = text(&again);
    assert_eq!(log.matches("spend warning").count(), 1, "{log}");
    assert_eq!(log.matches("thinking hard").count(), 2, "{log}");
}

#[test]
fn a_codex_overseer_answers_and_resumes_its_thread() {
    let repo = Repo::new("");
    let file = repo.session.home.path().join("codex-script.json");
    std::fs::write(&file, json!({ "work": [{ "say": "noted" }] }).to_string()).unwrap();
    let id = repo.call(
        "overseer.open",
        &json!({ "agent": "codex", "program": FAKE, "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let first = say(&repo, &id, "who is stuck?");
    assert!(text(&first).contains("[assistant] noted"), "{first}");
    let thread = first["conversation"]["agentSession"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(thread.starts_with("th-"), "{first}");
    let second = say(&repo, &id, "and now?");
    assert_eq!(second["conversation"]["agentSession"], thread.as_str());
    assert_eq!(second["conversation"]["state"], "idle");
}
