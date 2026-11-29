//! What keeps wake safe: agents answering each other without end are cut
//! off and a person is told, and `urgent` comes from a small quota.

use serde_json::json;

use crate::common::Session;
use crate::mail_deadline::{call, call_as, refused_as, terminal};

#[test]
fn agents_answering_each_other_without_a_person_are_cut_off_and_the_person_told_once() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, a_address) = terminal(&session);
    let (b, _) = terminal(&session);
    let first = call_as(
        &session,
        &b,
        "message.send",
        &json!({ "to": [a_address], "body": "ping" }),
    );
    let mut last = first["message"]["id"].as_str().unwrap().to_owned();
    // Nineteen more replies make twenty agent messages in a row.
    for n in 1..20 {
        let who = if n % 2 == 1 { &a } else { &b };
        let sent = call_as(
            &session,
            who,
            "message.reply",
            &json!({ "message": last, "body": format!("pong {n}") }),
        );
        last = sent["message"]["id"].as_str().unwrap().to_owned();
    }
    // The twenty-first is refused, for either of them, as often as they try.
    for who in [&a, &b, &a] {
        let why = refused_as(
            &session,
            who,
            "message.reply",
            &json!({ "message": last, "body": "again" }),
        );
        assert!(why.contains("20 agent messages in a row"), "{why}");
    }
    let thread = call(&session, "message.thread", &json!({ "message": last }));
    let messages = thread["messages"].as_array().unwrap();
    assert_eq!(
        messages
            .iter()
            .filter(|m| m["from"] != "agent:dispatch")
            .count(),
        20,
        "nothing more was sent"
    );
    let notices: Vec<_> = call(&session, "message.inbox", &json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["message"]["data"]["type"] == "x-breaker")
        .cloned()
        .collect();
    assert_eq!(notices.len(), 1, "the person is told once: {notices:?}");
    assert!(
        notices[0]["message"]["body"]
            .as_str()
            .unwrap()
            .contains("20 messages in a row"),
        "{notices:?}"
    );

    // A person writes in the thread: the agents may go on.
    call(
        &session,
        "message.reply",
        &json!({ "message": last, "body": "Carry on, briefly." }),
    );
    let on = call_as(
        &session,
        &a,
        "message.reply",
        &json!({ "message": last, "body": "Thanks." }),
    );
    assert_eq!(on["message"]["body"], "Thanks.");
}

#[test]
fn a_session_gets_ten_urgent_messages_an_hour_and_the_rest_go_as_plain_mail() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, _) = terminal(&session);
    let (_, b_address) = terminal(&session);
    let urgently = |n: usize| {
        call_as(
            &session,
            &a,
            "message.send",
            &json!({ "to": [b_address], "body": format!("now {n}"), "urgent": true }),
        )
    };
    for n in 0..10 {
        let sent = urgently(n);
        assert_eq!(sent["message"]["urgent"], true, "{sent}");
        assert!(sent.get("urgentRefused").is_none(), "{sent}");
    }
    let over = urgently(10);
    assert_eq!(over["message"]["urgent"], false, "{over}");
    assert_eq!(over["urgentRefused"], true, "{over}");
    // A person's urgent is theirs to give.
    let mine = call(
        &session,
        "message.send",
        &json!({ "to": [b_address], "body": "now", "urgent": true }),
    );
    assert_eq!(mine["message"]["urgent"], true);
}
