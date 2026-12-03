//! Step 10: channels, and gates a person must answer.

use serde_json::{Value, json};

use crate::common::Session;

fn ok(out: &std::process::Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn as_session(
    session: &Session,
    token: &str,
    method: &str,
    params: &Value,
) -> std::process::Output {
    session.run_as(token, &["call", method, &params.to_string(), "--json"])
}

#[test]
fn a_session_that_asks_a_gate_stays_blocked_until_a_person_answers() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (t, token) = session.token_terminal();
    let asked = ok(&as_session(
        &session,
        &token,
        "gate.ask",
        &json!({ "type": "scope", "body": "May I edit src/main.rs?",
                 "data": { "paths": ["src/main.rs"], "reason": "the bug is there" } }),
    ));
    let gate = asked["message"]["id"].as_str().unwrap().to_owned();
    assert_eq!(asked["message"]["choices"], json!(["grant", "deny"]));
    let me = session.run_json(&["session", "get", &t]);
    assert_eq!(me["state"], "blocked");
    assert_eq!(me["status"]["kind"], "permission");
    assert_eq!(me["waitingOn"], gate);

    // Bad data is refused before anything is sent.
    let bad = as_session(
        &session,
        &token,
        "gate.ask",
        &json!({ "type": "tool-approval", "body": "run?", "data": { "tool": "Bash" } }),
    );
    assert_eq!(bad.status.code(), Some(64));

    // The session cannot answer its own gate, by either door.
    let out = session.run_as(&token, &["gate", "answer", &gate, "grant"]);
    assert_eq!(out.status.code(), Some(77));
    let out = as_session(
        &session,
        &token,
        "message.reply",
        &json!({ "message": gate, "body": "granted", "choice": "grant" }),
    );
    assert_eq!(out.status.code(), Some(77));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        session.run_json(&["session", "get", &t])["state"],
        "blocked"
    );

    // A person answers.
    session.run_json(&["gate", "answer", &gate, "grant"]);
    let me = session.run_json(&["session", "get", &t]);
    assert_eq!(me["state"], "working");
    assert!(me["waitingOn"].is_null());
    let seen = ok(&as_session(
        &session,
        &token,
        "gate.get",
        &json!({ "gate": gate }),
    ));
    assert_eq!(seen["answer"]["choice"], "grant");
    session.run_json(&["terminal", "kill", &t]);
}

#[test]
fn a_channel_reaches_its_members_but_not_the_sender() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, token_a) = session.token_terminal();
    let (b, token_b) = session.token_terminal();
    for token in [&token_a, &token_b] {
        ok(&session.run_as(token, &["channel", "join", "backend", "--json"]));
    }
    let b_address = session.run_json(&["session", "get", &b])["address"].clone();
    let refused = as_session(
        &session,
        &token_a,
        "channel.leave",
        &json!({ "channel": "backend", "member": b_address }),
    );
    assert_eq!(
        refused.status.code(),
        Some(77),
        "a session leaves only as itself"
    );

    let sent = ok(&as_session(
        &session,
        &token_a,
        "message.send",
        &json!({ "to": ["channel:backend"], "body": "deploying" }),
    ));
    let deliveries = sent["deliveries"].as_array().unwrap();
    assert_eq!(deliveries.len(), 1, "{sent}");
    assert_eq!(deliveries[0]["recipient"], b_address);
    assert_eq!(deliveries[0]["via"], "channel");
    let inbox = ok(&as_session(&session, &token_b, "message.inbox", &json!({})));
    assert_eq!(inbox["items"][0]["message"]["body"], "deploying");
    for t in [a, b] {
        session.run_json(&["terminal", "kill", &t]);
    }
}

#[test]
fn a_killed_sessions_tool_gate_is_withdrawn_with_why() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (t, token) = session.token_terminal();
    let tool = json!({ "type": "tool-approval", "body": "May I run it?",
                       "data": { "tool": "Bash", "input": { "command": "ls" } } });
    let asked = ok(&as_session(&session, &token, "gate.ask", &tool));
    let gate = asked["message"]["id"].as_str().unwrap().to_owned();

    session.run_json(&["terminal", "kill", &t]);

    let got = session.run_json(&["call", "gate.get", &json!({ "gate": gate }).to_string()]);
    assert_eq!(got["answer"]["choice"], "deny", "{got}");
    assert!(
        got["answer"]["body"]
            .as_str()
            .unwrap()
            .contains(&format!("session {t} ended")),
        "{got}"
    );
    let open = session.run_json(&["call", "overseer.attention"]);
    assert!(!open["gates"].to_string().contains(&gate), "{open}");
}
