//! The setup survey, the first conversation a new person has: the app
//! opens a fresh conversation and asks the Overseer to look around. It
//! reads without asking anyone, and what it does ask reaches its person,
//! in Needs you and in the chat.

use serde_json::{Value, json};

use super::scopes::open_at;
use super::talk::{open, say, text, wait_quiet};
use super::tools::wait_item;
use crate::runs::Repo;

fn lines(transcript: &Value) -> Vec<Value> {
    transcript["lines"].as_array().unwrap().clone()
}

#[test]
fn the_setup_survey_reads_without_asking_and_its_ask_reaches_the_person() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "linear_search", "arguments": { "query": "onboarding" }, "ask": true },
            { "mcp": "linear_issue", "arguments": { "id": "APP-1" }, "ask": true },
            { "mcp": "task_list", "arguments": { "project": "p" }, "ask": true },
            { "mcp": "overseer_projects", "arguments": {}, "ask": true },
            { "mcp": "session_label", "arguments": { "label": "setting up" }, "ask": true },
            { "say": "after" },
        ] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "Look around and tell me what you see." }),
    );
    let item = wait_item(&repo, |i| {
        i["asked"]["tool"] == "mcp__dispatch__session_label"
    });
    let gate = item["item"].as_str().unwrap().to_owned();
    assert_eq!(item["kind"], "gate", "{item}");
    let attention = repo.call("overseer.attention", &json!({}));
    let asked: Vec<&Value> = attention["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "gate")
        .collect();
    assert_eq!(asked.len(), 1, "only the write asked: {attention}");

    // In the chat, a card its person answers with buttons, which the
    // Overseer itself is never told of.
    let now = repo.call("overseer.conversation", &json!({ "conversation": id }));
    let card = lines(&now)
        .into_iter()
        .find(|l| l["refs"]["item"] == gate.as_str())
        .unwrap_or_else(|| panic!("no card for {gate}: {}", text(&now)));
    assert_eq!(card["role"], "report", "{card}");
    assert_eq!(card["refs"]["kind"], "gate", "{card}");
    assert_eq!(card["refs"]["gateType"], "tool-approval", "{card}");
    assert!(
        card["refs"]["choices"]
            .as_array()
            .is_some_and(|c| c.contains(&json!("approve")) && c.contains(&json!("deny"))),
        "{card}"
    );
    assert_eq!(card["delivered"], true, "{card}");
    assert!(
        !text(&now).contains(&gate),
        "no line shows the gate's id: {}",
        text(&now)
    );

    repo.call(
        "overseer.answer",
        &json!({ "item": gate, "choice": "approve" }),
    );
    let log = text(&wait_quiet(&repo, &id));
    assert!(log.contains("[assistant] after"), "{log}");
    for read in [
        "linear_search",
        "linear_issue",
        "task_list",
        "overseer_projects",
    ] {
        assert!(
            !log.contains(&format!("{read}: a person answered")),
            "{read} asked: {log}"
        );
    }
}

/// Main and a project's Overseer alike read their person's past chats
/// unasked, while a tool that writes still asks.
#[test]
fn every_overseer_reads_past_chats_without_asking_and_still_asks_to_write() {
    let claude = tempfile::tempdir().unwrap();
    let chats = claude.path().join("projects/-shop");
    std::fs::create_dir_all(&chats).unwrap();
    let said = json!({ "type": "user", "cwd": "/shop", "entrypoint": "cli",
        "message": { "content": [{ "type": "text", "text": "Fix the login loop" }] } });
    std::fs::write(chats.join("a1.jsonl"), format!("{said}\n")).unwrap();
    let repo = Repo::with_env(
        "",
        &[("CLAUDE_CONFIG_DIR", claude.path().to_str().unwrap())],
    );
    let project = repo.call("project.list", &json!({}))["projects"][0]["id"].clone();
    for scope in [
        json!({ "level": "main" }),
        json!({ "level": "workspace", "project": project }),
    ] {
        let id = open_at(
            &repo,
            &scope,
            &json!({ "work": [
                { "mcp": "chat_search", "arguments": { "query": "login" }, "ask": true },
                { "mcp": "chat_read", "arguments": { "chat": "a1" }, "ask": true },
                { "mcp": "session_label", "arguments": { "label": "reading" }, "ask": true },
            ] }),
        );
        let id = id["id"].as_str().unwrap();
        repo.call(
            "overseer.say",
            &json!({ "conversation": id, "text": "What did I say about login?" }),
        );
        // The first thing it asks is the write, after both reads.
        let item = wait_item(&repo, |i| i["kind"] == "gate");
        assert_eq!(
            item["asked"]["tool"], "mcp__dispatch__session_label",
            "{scope}: {item}"
        );
        repo.call(
            "overseer.answer",
            &json!({ "item": item["item"], "choice": "approve" }),
        );
        let log = text(&wait_quiet(&repo, id));
        for read in ["chat_search", "chat_read"] {
            let line = log.lines().find(|l| l.contains(&format!("{read} said:")));
            assert!(
                line.is_some_and(|l| l.contains("Fix the login loop")),
                "{scope}: {read}: {log}"
            );
        }
        assert_eq!(log.matches("a person answered").count(), 1, "{log}");
    }
}

#[test]
fn a_turn_that_fails_says_why_once() {
    let repo = Repo::new("");
    let limit = "You've hit your weekly limit · resets Mon 9am";
    let id = open(&repo, &json!({ "fail": limit, "work": [{ "say": limit }] }));
    let log = text(&say(&repo, &id, "hello"));
    assert_eq!(log.matches(limit).count(), 1, "said once: {log}");

    let other = open(
        &repo,
        &json!({ "fail": "boom", "work": [{ "say": "working on it" }] }),
    );
    let log = text(&say(&repo, &other, "hello"));
    assert!(
        log.contains("[error] The Overseer's turn failed: boom"),
        "an error the agent never said is said: {log}"
    );
}
