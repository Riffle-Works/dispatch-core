//! `message.wait`: the core holds the asker's call until the answer is
//! stored, the question's deadline passes, or its time is up, and says
//! which. The MCP's `msg_ask` sends a blocking question and loops on it, so
//! an agent sees one call.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::common::Session;
use crate::mail_deadline::{call, call_as, now_ms, refused_as, terminal};
use crate::mcp::Mcp;

/// `asker` asks `address` a blocking question; its id.
fn ask(session: &Session, asker: &str, address: &str, extra: &serde_json::Value) -> String {
    let mut draft = json!({ "to": [address], "body": "Which cache?", "kind": "question",
                            "blocking": true, "choices": ["redis", "none"] });
    for (k, v) in extra.as_object().unwrap() {
        draft[k] = v.clone();
    }
    call_as(session, asker, "message.send", &draft)["message"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_wait_returns_the_answer_the_moment_it_is_stored() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (asker, _) = terminal(&session);
    let (answerer, address) = terminal(&session);

    // Held, then answered: the wait comes back as the answer is stored.
    let question = ask(&session, &asker, &address, &json!({}));
    let answered_at = std::thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let got = call_as(
                &session,
                &asker,
                "message.wait",
                &json!({ "message": question }),
            );
            (got, Instant::now())
        });
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!waiting.is_finished(), "nothing to say yet: it is held");
        let replied = Instant::now();
        call_as(
            &session,
            &answerer,
            "message.reply",
            &json!({ "message": question, "body": "Redis.", "choice": "redis" }),
        );
        let (got, returned) = waiting.join().unwrap();
        assert_eq!(got["state"], "answered", "{got}");
        assert_eq!(got["answer"]["body"], "Redis.");
        assert_eq!(got["answer"]["choice"], "redis");
        assert_eq!(got["message"]["id"], question.as_str());
        assert_eq!(got["deliveries"][0]["state"], "answered");
        returned.duration_since(replied)
    });
    assert!(
        answered_at < Duration::from_secs(3),
        "it came back with the answer, not at a later look: {answered_at:?}"
    );
    // Asked again, it answers at once.
    let again = call_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": question }),
    );
    assert_eq!(again["state"], "answered");
}

#[test]
fn a_wait_says_expired_at_the_deadline_and_waiting_when_its_time_is_up() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (asker, _) = terminal(&session);
    let (answerer, address) = terminal(&session);

    // Nobody answers before its deadline: `expired`, at the deadline.
    let deadline = now_ms() + 2000;
    let lost = ask(
        &session,
        &asker,
        &address,
        &json!({ "expiresAtMs": deadline }),
    );
    let started = Instant::now();
    let got = call_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": lost }),
    );
    assert_eq!(got["state"], "expired", "{got}");
    assert!(got["answer"].is_null());
    assert_eq!(got["deliveries"][0]["state"], "expired");
    assert!(now_ms() >= deadline, "not before its deadline");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "nor at the cap"
    );

    // Its time is up first: `waiting`, to call again.
    let open = ask(&session, &asker, &address, &json!({}));
    let started = Instant::now();
    let got = call_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": open, "timeoutMs": 400 }),
    );
    assert_eq!(got["state"], "waiting", "{got}");
    assert!(started.elapsed() >= Duration::from_millis(400));

    // Only the asker waits on it; the operator may look too.
    let why = refused_as(
        &session,
        &answerer,
        "message.wait",
        &json!({ "message": open, "timeoutMs": 1 }),
    );
    assert!(why.contains("no message"), "{why}");
    let seen = call(
        &session,
        "message.wait",
        &json!({ "message": open, "timeoutMs": 1 }),
    );
    assert_eq!(seen["state"], "waiting");
    // A plain message gets no answer to wait for.
    let plain = call_as(
        &session,
        &asker,
        "message.send",
        &json!({ "to": [address], "body": "FYI" }),
    );
    let why = refused_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": plain["message"]["id"] }),
    );
    assert!(why.contains("question"), "{why}");
}

#[test]
fn the_mcps_blocking_ask_is_one_call_that_comes_back_with_the_answer() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (answerer, address) = terminal(&session);
    let repo = tempfile::tempdir().unwrap();
    let mut agent = Mcp::start(
        &session,
        repo.path(),
        &[("DISPATCH_SESSION_ID", "asker")],
        "claude-code",
    );
    let result = std::thread::scope(|scope| {
        // The other session finds the question in its inbox and answers.
        scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let inbox = call_as(&session, &answerer, "message.inbox", &json!({}));
                if let Some(item) = inbox["items"].as_array().unwrap().first() {
                    assert_eq!(item["message"]["blocking"], true, "{item}");
                    std::thread::sleep(Duration::from_millis(700));
                    call_as(
                        &session,
                        &answerer,
                        "message.reply",
                        &json!({ "message": item["message"]["id"], "body": "Ship it." }),
                    );
                    return;
                }
                assert!(Instant::now() < deadline, "the question never arrived");
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        agent.tool(
            "msg_ask",
            &json!({ "to": [address], "body": "Ship or hold?" }),
        )
    });
    let got = &result["structuredContent"];
    assert_eq!(got["state"], "answered", "{result}");
    assert_eq!(got["answer"]["body"], "Ship it.");

    // With no answer in the time it is given, it says so and names the
    // question, and `msg_wait` picks the wait up again.
    let asked = agent.tool(
        "msg_ask",
        &json!({ "to": [address], "body": "And the docs?", "waitSeconds": 1 }),
    );
    let pending = &asked["structuredContent"];
    assert_eq!(pending["state"], "waiting", "{asked}");
    let id = pending["message"]["id"].as_str().unwrap().to_owned();
    call_as(
        &session,
        &answerer,
        "message.reply",
        &json!({ "message": id, "body": "Later." }),
    );
    let later = agent.tool("msg_wait", &json!({ "message": id, "waitSeconds": 5 }));
    assert_eq!(later["structuredContent"]["state"], "answered", "{later}");
    assert_eq!(later["structuredContent"]["answer"]["body"], "Later.");
}
