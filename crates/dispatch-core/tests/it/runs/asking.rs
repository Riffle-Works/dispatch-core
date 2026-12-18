//! A run whose agent asks its person something and ends its turn waits for
//! the answer, flagged as the question, and the answer resumes the agent's
//! own session as its next turn.

use std::time::Duration;

use serde_json::{Value, json};

use super::Repo;

fn me() -> String {
    format!(
        "human:{}",
        std::env::var("USER").unwrap_or_default().to_lowercase()
    )
}

/// Asks with `ask`, ends its turn; resumed with `answer` in its prompt, it
/// writes and commits.
fn script(ask: &Value, answer: &str) -> Value {
    json!({
        "echoPrompt": true,
        "work": [{ "say": "I need to know something first." }, ask],
        "when": [{ "contains": answer, "steps": [
            { "write": "src/offline.txt", "content": "indexeddb\n" },
            { "commit": "Add offline mode" },
        ] }],
    })
}

/// The attention item for message `id`, if it is listed.
fn flagged(repo: &Repo, id: &str) -> Option<Value> {
    repo.call("overseer.attention", &json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item"] == id)
        .cloned()
}

#[test]
fn a_run_that_asks_waits_and_the_answer_resumes_it_to_ready() {
    let repo = Repo::new("");
    let task = repo.task("Add offline mode", &["src/**"]);
    let ask = json!({ "mcp": "msg_send", "arguments": { "to": [me()],
        "body": "Which store should offline mode use?", "kind": "question", "blocking": true } });
    let id = repo.start(
        &task,
        "claude",
        &script(&ask, "Use IndexedDB"),
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "waiting");
    let question = run["asked"][0].as_str().unwrap().to_owned();
    assert!(run["reason"].as_str().unwrap().contains(&question), "{run}");
    assert_eq!(run["round"], 0);
    let session = run["agentSession"].clone();

    // Unanswered, it just waits: no review, no failure, no fix round.
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(repo.run(&id)["state"], "waiting");
    let item = flagged(&repo, &question).expect("the question is flagged");
    assert_eq!(item["kind"], "question");
    assert_eq!(item["run"], id.as_str());
    assert!(flagged(&repo, &id).is_none(), "the run is not a failure");

    repo.call(
        "message.reply",
        &json!({ "message": question, "body": "Use IndexedDB." }),
    );
    let run = repo.wait_state(&id, "ready");
    assert_eq!(run["round"], 0, "an answer is not a fix round");
    assert_eq!(run["agentSession"], session, "its own session, resumed");
    assert!(run["asked"].as_array().unwrap().is_empty(), "{run}");
    let log = repo.log_text(&id);
    assert!(log.contains("its person answered; resuming"), "{log}");
    assert!(
        log.contains("Which store should offline mode use?"),
        "{log}"
    );
    assert!(log.contains("They answered:"), "{log}");
    assert!(log.contains("Use IndexedDB."), "{log}");
    assert!(flagged(&repo, &question).is_none());
}

#[test]
fn a_gate_the_agent_asked_holds_the_run_until_a_person_decides_it() {
    let repo = Repo::new("");
    let task = repo.task("Fix the flaky test", &["src/**"]);
    let ask = json!({ "mcp": "gate_ask", "arguments": { "type": "wake",
        "body": "It does not reproduce. Wake t-2 to look?",
        "data": { "target": "t-2", "message": "look" } } });
    let id = repo.start(
        &task,
        "claude",
        &script(&ask, "It is fixed upstream"),
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "waiting");
    let gate = run["asked"][0].as_str().unwrap().to_owned();
    assert_eq!(flagged(&repo, &gate).unwrap()["kind"], "gate");
    repo.call(
        "gate.answer",
        &json!({ "gate": gate, "choice": "deny", "body": "It is fixed upstream." }),
    );
    repo.wait_state(&id, "ready");
    let log = repo.log_text(&id);
    assert!(log.contains("They answered `deny`:"), "{log}");
}

#[test]
fn a_stopped_runs_open_question_is_withdrawn_and_a_late_reply_refused() {
    let repo = Repo::new("");
    let task = repo.task("Add offline mode", &["src/**"]);
    let ask = json!({ "mcp": "msg_send", "arguments": { "to": [me()],
        "body": "Which store should offline mode use?", "kind": "question", "blocking": true,
        "choices": ["IndexedDB", "localStorage"] } });
    let id = repo.start(
        &task,
        "claude",
        &script(&ask, "IndexedDB"),
        &json!({ "mode": "bypassPermissions" }),
    );
    let run = repo.wait_state(&id, "waiting");
    let question = run["asked"][0].as_str().unwrap().to_owned();
    assert!(
        flagged(&repo, &question).is_some(),
        "the question is flagged"
    );

    repo.call("run.stop", &json!({ "run": id }));
    assert!(
        flagged(&repo, &question).is_none(),
        "a stopped run's question no longer needs its person"
    );
    let thread = repo.call("message.thread", &json!({ "message": question }));
    let answer = thread["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["replyTo"] == question.as_str())
        .cloned()
        .unwrap_or_else(|| panic!("the question is answered: {thread}"));
    assert_eq!(answer["data"]["withdrawn"], "the run stopped", "{answer}");
    assert!(
        answer["body"].as_str().unwrap().contains("the run stopped"),
        "{answer}"
    );

    let late = repo.refused(
        "message.reply",
        &json!({ "message": question, "body": "IndexedDB.", "choice": "IndexedDB" }),
    );
    assert!(late.contains("withdrawn"), "{late}");
    assert!(late.contains("the run stopped"), "{late}");
}
