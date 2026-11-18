//! Step 9: messages, deliveries, inboxes and threads.

use serde_json::{Value, json};

use crate::common::Session;
use crate::mcp::Mcp;

fn ok(out: &std::process::Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn call(session: &Session, method: &str, params: &Value) -> Value {
    session.run_json(&["call", method, &params.to_string()])
}

fn call_as(session: &Session, token: &str, method: &str, params: &Value) -> std::process::Output {
    session.run_as(token, &["call", method, &params.to_string(), "--json"])
}

#[test]
fn a_message_to_an_offline_session_waits_and_arrives_when_it_returns() {
    let session = Session::new();
    let _core = session.start_foreground();
    let repo = tempfile::tempdir().unwrap();
    let mut agent = Mcp::start(
        &session,
        repo.path(),
        &[("DISPATCH_SESSION_ID", "k1")],
        "claude-code",
    );
    let me = agent.tool("whoami", &json!({}))["structuredContent"].clone();
    let address = me["address"].as_str().unwrap().to_owned();
    agent.close();

    let sent = call(
        &session,
        "message.send",
        &json!({ "to": [address], "body": "are you there?" }),
    );
    assert_eq!(sent["deliveries"][0]["state"], "held", "it waits");
    assert_eq!(
        sent["message"]["from"],
        format!("human:{}", address.split(['/', ':']).nth(1).unwrap())
    );

    let mut back = Mcp::start(
        &session,
        repo.path(),
        &[("DISPATCH_SESSION_ID", "k1")],
        "claude-code",
    );
    let inbox = call(&session, "message.inbox", &json!({ "recipient": address }));
    assert_eq!(
        inbox["items"][0]["delivery"]["state"], "notified",
        "it arrived"
    );
    let read = back.tool("inbox_read", &json!({}))["structuredContent"].clone();
    assert_eq!(read["items"][0]["message"]["body"], "are you there?");
    let again = back.tool("inbox_read", &json!({}))["structuredContent"].clone();
    assert_eq!(again["items"], json!([]), "reading marks it read");
}

#[test]
fn a_session_cannot_read_another_sessions_mail() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, token_a) = session.token_terminal();
    let (b, token_b) = session.token_terminal();
    let b_address = session.run_json(&["session", "get", &b])["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let sent = call(
        &session,
        "message.send",
        &json!({ "to": [b_address], "body": "for b only" }),
    );
    let id = sent["message"]["id"].as_str().unwrap();

    let out = call_as(
        &session,
        &token_a,
        "message.inbox",
        &json!({ "recipient": b_address }),
    );
    assert_eq!(out.status.code(), Some(77), "forbidden");
    let out = call_as(
        &session,
        &token_a,
        "message.thread",
        &json!({ "message": id }),
    );
    assert_eq!(out.status.code(), Some(66), "not even told it exists");
    let mine = ok(&call_as(&session, &token_a, "message.inbox", &json!({})));
    assert_eq!(mine["items"], json!([]));

    let theirs = ok(&call_as(&session, &token_b, "message.inbox", &json!({})));
    assert_eq!(theirs["items"][0]["message"]["body"], "for b only");
    for t in [a, b] {
        session.run_json(&["terminal", "kill", &t]);
    }
}

#[test]
fn a_question_is_answered_once_with_one_of_its_choices() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (t, token) = session.token_terminal();
    let address = session.run_json(&["session", "get", &t])["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let asked = call(
        &session,
        "message.send",
        &json!({ "to": [address], "body": "ship it?", "kind": "question", "choices": ["yes", "no"] }),
    );
    let q = asked["message"]["id"].as_str().unwrap();

    let bad = call_as(
        &session,
        &token,
        "message.reply",
        &json!({ "message": q, "body": "maybe", "choice": "maybe" }),
    );
    assert_eq!(bad.status.code(), Some(64));
    let answer = ok(&call_as(
        &session,
        &token,
        "message.reply",
        &json!({ "message": q, "body": "yes", "choice": "yes" }),
    ));
    assert_eq!(answer["message"]["kind"], "answer");
    assert_eq!(answer["message"]["thread"], q);
    let twice = call_as(
        &session,
        &token,
        "message.reply",
        &json!({ "message": q, "body": "no", "choice": "no" }),
    );
    assert_eq!(twice.status.code(), Some(73), "conflict");

    let thread = call(&session, "message.thread", &json!({ "message": q }));
    assert_eq!(thread["messages"].as_array().unwrap().len(), 2);
    let inbox = call(
        &session,
        "message.inbox",
        &json!({ "recipient": address, "state": ["answered"] }),
    );
    assert_eq!(
        inbox["items"][0]["message"]["id"], q,
        "its delivery is answered"
    );
    session.run_json(&["terminal", "kill", &t]);
}

#[test]
fn a_session_with_unread_mail_sees_the_count_on_its_next_tool_result() {
    let session = Session::new();
    let _core = session.start_foreground();
    let repo = tempfile::tempdir().unwrap();
    let mut agent = Mcp::start(
        &session,
        repo.path(),
        &[("CLAUDE_CODE_SESSION_ID", "s-1")],
        "claude-code",
    );
    let quiet = agent.tool("agent_list", &json!({}));
    assert_eq!(
        quiet["content"].as_array().unwrap().len(),
        1,
        "no mail, no footer"
    );

    let me = agent.tool("whoami", &json!({}))["structuredContent"].clone();
    for body in ["one", "two"] {
        call(
            &session,
            "message.send",
            &json!({ "to": [me["address"]], "body": body }),
        );
    }
    let result = agent.tool("agent_list", &json!({}));
    let footer = result["content"][1]["text"].as_str().unwrap();
    assert!(
        footer.starts_with("[dispatch] 2 unread (from human:"),
        "{footer}"
    );
    assert!(footer.ends_with("Call inbox_read."));
    assert_eq!(result["_meta"]["dispatch/unread"], 2);
    let whoami = agent.tool("whoami", &json!({}))["structuredContent"].clone();
    assert_eq!(whoami["unread"], 2);

    // A hook outside the MCP sees the same mail, for the same session.
    let mut hook = session
        .command()
        .args(["mcp", "hook", "claude-code", "PostToolUse"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        hook.stdin.as_mut().unwrap(),
        br#"{"session_id":"s-1","tool_name":"Bash"}"#,
    )
    .unwrap();
    drop(hook.stdin.take());
    let out = hook.wait_with_output().unwrap();
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(context.contains("2 unread"), "{context}");

    agent.tool("inbox_read", &json!({}));
    let after = agent.tool("agent_list", &json!({}));
    assert_eq!(
        after["content"].as_array().unwrap().len(),
        1,
        "read mail is not news"
    );
}

#[test]
fn marking_a_message_read_or_replying_to_it_handles_only_your_own_copy() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, token_a) = session.token_terminal();
    let (b, token_b) = session.token_terminal();
    let address = |t: &str| {
        session.run_json(&["session", "get", t])["address"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (a_address, b_address) = (address(&a), address(&b));
    let unread =
        |token: &str| ok(&call_as(&session, token, "message.unread", &json!({})))["count"].clone();

    // The operator writes to both; a marks its copy read, b's stays unread.
    let both = call(
        &session,
        "message.send",
        &json!({ "to": [a_address, b_address], "body": "standup at ten" }),
    );
    let id = both["message"]["id"].as_str().unwrap().to_owned();
    let marked = ok(&call_as(
        &session,
        &token_a,
        "message.markRead",
        &json!({ "message": id }),
    ));
    assert_eq!(marked["deliveries"][0]["state"], "read", "{marked}");
    assert_eq!(marked["deliveries"][0]["recipient"], a_address.as_str());
    assert_eq!(unread(&token_a), 0);
    assert_eq!(unread(&token_b), 1, "b's copy is b's");

    // The CLI takes the states a word, a comma list, a JSON array or a
    // repeated flag at a time.
    for states in [
        vec!["--state", "read"],
        vec!["--state", "read,answered"],
        vec!["--state", r#"["read"]"#],
        vec!["--state", "answered", "--state", "read"],
    ] {
        let mut args = vec!["message", "inbox", "--recipient", a_address.as_str()];
        args.extend(states.iter().copied());
        let read = session.run_json(&args);
        assert_eq!(
            read["items"][0]["message"]["id"],
            id.as_str(),
            "{states:?}: {read}"
        );
    }

    // A message that was never yours cannot be marked.
    let own = call(
        &session,
        "message.send",
        &json!({ "to": [b_address], "body": "for b only" }),
    );
    let theirs = own["message"]["id"].as_str().unwrap();
    let out = call_as(
        &session,
        &token_a,
        "message.markRead",
        &json!({ "message": theirs }),
    );
    assert_eq!(out.status.code(), Some(66), "not found");
    assert_eq!(unread(&token_b), 2);

    // Replying to a plain message handles it too.
    ok(&call_as(
        &session,
        &token_b,
        "message.reply",
        &json!({ "message": id, "body": "on my way" }),
    ));
    assert_eq!(unread(&token_b), 1, "only the one replied to is read");
    let inbox = ok(&call_as(
        &session,
        &token_b,
        "message.inbox",
        &json!({ "state": ["read"] }),
    ));
    assert_eq!(inbox["items"][0]["message"]["id"], id.as_str());
    for t in [a, b] {
        session.run_json(&["terminal", "kill", &t]);
    }
}
