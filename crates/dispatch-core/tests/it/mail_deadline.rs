//! A message may carry a key and a deadline: a second send under the same
//! key returns the first message, and a delivery still unread at its
//! deadline is `expired`, announced, and told to its sender.

use std::io::Write as _;

use serde_json::{Value, json};

use crate::common::Session;
use crate::team_sessions::read_until;

pub fn call(session: &Session, method: &str, params: &Value) -> Value {
    session.run_json(&["call", method, &params.to_string()])
}

pub fn call_as(session: &Session, token: &str, method: &str, params: &Value) -> Value {
    let out = session.run_as(token, &["call", method, &params.to_string(), "--json"]);
    assert!(
        out.status.success(),
        "{method}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

/// The error a call made as `token`'s session fails with.
pub fn refused_as(session: &Session, token: &str, method: &str, params: &Value) -> String {
    let out = session.run_as(token, &["call", method, &params.to_string()]);
    assert!(!out.status.success(), "{method} should have been refused");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

pub fn now_ms() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    i64::try_from(now.as_millis()).unwrap()
}

/// A terminal's session: its token and its address.
pub fn terminal(session: &Session) -> (String, String) {
    let (t, token) = session.token_terminal();
    let address = session.run_json(&["session", "get", &t])["address"]
        .as_str()
        .unwrap()
        .to_owned();
    (token, address)
}

#[test]
fn the_same_key_twice_returns_one_message() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (token, address) = terminal(&session);
    let draft = json!({ "to": [address], "body": "Deploy is done.", "key": "deploy-42" });
    let first = call(&session, "message.send", &draft);
    let again = call(&session, "message.send", &draft);
    assert_eq!(first["message"]["id"], again["message"]["id"], "{again}");
    assert_eq!(first["deliveries"], again["deliveries"], "{again}");
    let inbox = call_as(&session, &token, "message.inbox", &json!({}));
    assert_eq!(inbox["items"].as_array().unwrap().len(), 1, "{inbox}");

    // The key is the sender's own: another sender's same key is its own message.
    let me = first["message"]["from"].clone();
    let theirs = call_as(
        &session,
        &token,
        "message.send",
        &json!({ "to": [me], "body": "Seen.", "key": "deploy-42" }),
    );
    assert_ne!(theirs["message"]["id"], first["message"]["id"]);

    // Without a key every send is a new message, as before.
    let plain = json!({ "to": [address], "body": "Deploy is done." });
    let one = call(&session, "message.send", &plain);
    let two = call(&session, "message.send", &plain);
    assert_ne!(one["message"]["id"], two["message"]["id"]);
}

#[test]
fn an_unread_delivery_past_its_deadline_is_expired_and_announced() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (asker, _) = terminal(&session);
    let (reader_token, address) = terminal(&session);
    let (mut events, mut writer) = session.operator_socket();
    let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": {} });
    writeln!(writer, "{req}").unwrap();
    read_until(&mut events, "the snapshot", |m| m["id"] == 1);

    // One nobody reads, and one read in time.
    let deadline = now_ms() + 1500;
    let send = |body: &str| {
        call_as(
            &session,
            &asker,
            "message.send",
            &json!({ "to": [address], "body": body, "expiresAtMs": deadline }),
        )
    };
    let read = send("Read me.");
    assert_eq!(read["message"]["expiresAtMs"], deadline, "{read}");
    let seen = call_as(
        &session,
        &reader_token,
        "message.inbox",
        &json!({ "markRead": true }),
    );
    assert_eq!(seen["items"].as_array().unwrap().len(), 1, "{seen}");
    let lost = send("Nobody reads me.");
    let lost_id = lost["message"]["id"].as_str().unwrap().to_owned();

    let event = read_until(&mut events, "the delivery to expire", |m| {
        m["method"] == "event"
            && m["params"]["type"] == "delivery.changed"
            && m["params"]["delivery"]["message"] == lost_id.as_str()
            && m["params"]["delivery"]["state"] == "expired"
    });
    let delivery = &event["params"]["delivery"];
    assert!(
        delivery["reason"].as_str().unwrap().contains("deadline"),
        "{delivery}"
    );
    assert!(now_ms() >= deadline, "never before its deadline");

    // It is no longer unread mail; the one read in time stays read.
    let unread = call_as(&session, &reader_token, "message.inbox", &json!({}));
    assert_eq!(unread["items"], json!([]), "{unread}");
    let all = call_as(
        &session,
        &reader_token,
        "message.inbox",
        &json!({ "state": ["read", "expired"] }),
    );
    let states: Vec<(&str, &str)> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["message"]["body"].as_str().unwrap(),
                i["delivery"]["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [("Nobody reads me.", "expired"), ("Read me.", "read")]
    );

    // The sender is told, once, by the core.
    let told = call_as(&session, &asker, "message.inbox", &json!({}));
    let notes: Vec<&Value> = told["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["message"])
        .collect();
    assert_eq!(notes.len(), 1, "{told}");
    assert_eq!(notes[0]["from"], "agent:dispatch");
    assert_eq!(notes[0]["kind"], "notice");
    assert_eq!(notes[0]["replyTo"], lost_id.as_str(), "in its thread");
    assert!(
        notes[0]["body"].as_str().unwrap().contains("expired"),
        "{told}"
    );

    // A deadline already past is refused, not sent to expire at once.
    let why = refused_as(
        &session,
        &asker,
        "message.send",
        &json!({ "to": [address], "body": "Too late.", "expiresAtMs": 1000 }),
    );
    assert!(why.contains("expiresAtMs"), "{why}");
}
