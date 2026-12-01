//! A gateway's health is what the core saw: whether its session is there,
//! when it last read its mail, and what it last said of the far side.

use serde_json::{Value, json};

use crate::common::Session;
use crate::mail_deadline::{call, call_as, refused_as};
use crate::mail_gateway::gateway;

fn listed(session: &Session) -> Value {
    call(session, "gateway.list", &json!({}))["gateways"][0].clone()
}

#[test]
fn a_gateways_health_says_whether_it_reads_its_mail_and_what_it_last_reported() {
    let session = Session::new();
    let _core = session.start_foreground();
    let gate = gateway(&session);

    // Given and registered, but it has not read its mail yet.
    let g = listed(&session);
    assert_eq!(g["health"], "waiting", "{g}");
    assert!(g["lastReadMs"].is_null());
    assert_ne!(g["holderState"], "ended", "{g}");

    // A read of its inbox is seen.
    call_as(&session, &gate, "message.inbox", &json!({}));
    let g = listed(&session);
    assert_eq!(g["health"], "ok", "{g}");
    assert!(g["lastReadMs"].as_i64().unwrap() > 0);

    // It says the far side refused it: shown, in its words.
    let reported = call_as(
        &session,
        &gate,
        "gateway.report",
        &json!({ "gateway": "test", "state": "trouble",
                 "detail": "Discord refused the token" }),
    );
    assert_eq!(reported["health"], "trouble", "{reported}");
    let g = listed(&session);
    assert_eq!(g["health"], "trouble");
    assert_eq!(g["report"]["detail"], "Discord refused the token");
    call_as(
        &session,
        &gate,
        "gateway.report",
        &json!({ "gateway": "test", "state": "connected" }),
    );
    assert_eq!(listed(&session)["health"], "ok");

    // Only the session holding a gateway reports for it.
    let other = call(
        &session,
        "session.join",
        &json!({ "client": "other", "key": "other" }),
    )["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let why = refused_as(
        &session,
        &other,
        "gateway.report",
        &json!({ "gateway": "test", "state": "connected" }),
    );
    assert!(why.contains("not held by"), "{why}");

    // Its session leaves: mail waits for it, and the list says so.
    call_as(&session, &gate, "session.leave", &json!({}));
    let g = listed(&session);
    assert_eq!(g["health"], "away", "{g}");
    assert_eq!(g["holderState"], "ended");
}
