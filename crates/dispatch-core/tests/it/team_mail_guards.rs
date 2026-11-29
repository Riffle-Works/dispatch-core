//! What keeps team mail safe to turn on: a core with older rules waits to
//! be updated instead of failing, no one sends mail until every teammate's
//! core reads it, and a device that sends too fast is refused by the line:
//! each message over the limit shows failed to its sender, and the person
//! it was for is told once.

use std::io::Write as _;

use serde_json::{Value, json};

use crate::server::wait_until;
use crate::team_mail::{call_as, join};
use crate::team_sessions::{call, read_until, sessions, submit_as, submit_under, team};

#[test]
fn mail_waits_for_every_teammate_and_newer_rules_ask_for_an_update() {
    let t = team();
    let alice_device = t.alice.me(&t.id);

    let bob_device = t.bob.me(&t.id);
    let to_bob = json!({ "to": [format!("human:{bob_device}")], "body": "Welcome!" });
    let sends = |device: &crate::server::Device, params: &Value| {
        device
            .session
            .run(&["call", "message.send", &params.to_string()])
    };

    // Bob just joined and runs no agent, yet his core announced what it
    // reads as soon as it synced: alice can write to him in person.
    wait_until("alice to be able to write to bob", || {
        sends(&t.alice, &to_bob).status.success()
    });
    wait_until("bob to get alice's welcome", || {
        call(&t.bob, "message.inbox", &json!({}))
            .to_string()
            .contains("Welcome!")
    });
    // The announcement is never a session, on either core.
    for device in [&t.alice, &t.bob] {
        for s in sessions(device) {
            assert_ne!(s["kind"], "core", "{s}");
            assert!(!s["id"].as_str().unwrap().ends_with("/core"), "{s}");
        }
        let snapshot = call(device, "events.subscribe", &json!({}));
        assert!(
            !snapshot["sessions"].to_string().contains("/core"),
            "{snapshot}"
        );
    }

    // Bob's core claims, on the line, rules too old for mail, as a core
    // from before team mail would: alice's core will not write to him,
    // naming him.
    let old = json!({ "type": "session",
        "record": { "machine": "m-old", "session": "core", "kind": "core",
                    "startedMs": 0, "endedMs": 0, "rules": 2 } });
    submit_as(&t, &t.bob, "c-old-core", &old);
    wait_until("alice's core to see bob's as too old", || {
        let out = sends(&t.alice, &to_bob);
        !out.status.success()
            && String::from_utf8_lossy(&out.stderr)
                .contains("bob needs to update Dispatch to get messages")
    });

    // A change on the line that needs rules newer than alice's core has:
    // her core stops applying the line there and asks to be updated, and
    // still reads the board.
    let future = json!({ "type": "mail", "device": t.bob.me(&t.id),
        "mail": { "id": "m-future", "toDevice": alice_device, "kind": "message", "body": "x" } });
    submit_under(&t, &t.bob, "c-future", 99, &future);
    wait_until("alice's core to refuse writes to the project", || {
        let out = t.alice.session.run(&[
            "call",
            "task.create",
            &json!({ "project": "work", "title": "After" }).to_string(),
        ]);
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("rules version 99")
    });
    let out = t.alice.session.run(&[
        "call",
        "task.create",
        &json!({ "project": "work", "title": "After" }).to_string(),
    ]);
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(why.contains("Update dispatch-core"), "{why}");
    let listed = call(&t.alice, "task.list", &json!({ "project": "work" }));
    assert!(listed.to_string().contains("Plan the launch"), "{listed}");
}

#[test]
fn the_sixty_first_message_in_a_minute_fails_too_fast_on_the_sending_core() {
    let t = team();
    let alice_device = t.alice.me(&t.id);
    let bob_device = t.bob.me(&t.id);
    let (_, bob_token) = join(&t.bob, "bob-agent");
    let (mut reader, mut writer) = t.bob.session.operator_socket();
    reader
        .get_ref()
        .set_read_timeout(Some(std::time::Duration::from_millis(300)))
        .unwrap();
    let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "events.subscribe", "params": {} });
    writeln!(writer, "{req}").unwrap();
    read_until(&mut reader, "the snapshot", |m| m["id"] == 1);

    // Bob's agent writes to alice sixty-one times inside a minute.
    let alice = format!("human:{alice_device}");
    let mut last = String::new();
    for n in 0..61 {
        let sent = call_as(
            &t.bob,
            &bob_token,
            "message.send",
            &json!({ "to": [alice], "body": format!("note {n}") }),
        )
        .unwrap();
        last = sent["message"]["id"].as_str().unwrap().to_owned();
    }

    // The line refuses the sixty-first, and bob's core says so to its sender.
    let event = read_until(&mut reader, "the sixty-first to fail", |m| {
        m["method"] == "event"
            && m["params"]["type"] == "delivery.changed"
            && m["params"]["delivery"]["state"] == "failed"
    });
    let delivery = &event["params"]["delivery"];
    assert_eq!(
        delivery["message"],
        last.as_str(),
        "only the last: {delivery}"
    );
    assert_eq!(delivery["recipient"], alice.as_str(), "{delivery}");
    assert!(
        delivery["reason"].as_str().unwrap().starts_with("too fast"),
        "{delivery}"
    );

    // Alice got the sixty before it and is told the rest were refused.
    wait_until("alice to get sixty and hear of the rest", || {
        let inbox = operator_inbox(&t);
        let from_bob = inbox
            .iter()
            .filter(|m| m["who"] == "bob" && m["from"].as_str().unwrap().contains(&bob_device))
            .count();
        from_bob == 60 && inbox.iter().any(|m| m["from"] == "agent:dispatch")
    });
    assert!(!operator_inbox(&t).iter().any(|m| m["body"] == "note 60"));
}

/// Every message in alice's own inbox.
fn operator_inbox(t: &crate::team_sessions::Team) -> Vec<Value> {
    let all = json!({ "state": ["held", "notified", "read"], "limit": 500 });
    call(&t.alice, "message.inbox", &all)["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["message"].clone())
        .collect()
}

#[test]
fn a_device_sending_too_fast_is_cut_off_and_the_operator_told_once() {
    let t = team();
    let alice_device = t.alice.me(&t.id);
    let bob_device = t.bob.me(&t.id);
    let sent = 63;
    for n in 0..sent {
        let mail = json!({ "type": "mail",
            "mail": { "id": format!("m-flood{n:03}"), "toDevice": alice_device,
                      "kind": "message", "body": format!("flood {n}") } });
        submit_as(&t, &t.bob, &format!("c-flood-{n}"), &mail);
    }
    let from_bob = |inbox: &[Value]| {
        inbox
            .iter()
            .filter(|m| m["from"] == format!("human:{bob_device}").as_str())
            .count()
    };
    wait_until("alice to get the first sixty and hear of the rest", || {
        let inbox = operator_inbox(&t);
        from_bob(&inbox) == 60 && inbox.iter().any(|m| m["from"] == "agent:dispatch")
    });
    let last = format!("flood {}", sent - 1);
    std::thread::sleep(std::time::Duration::from_secs(3));
    let inbox = operator_inbox(&t);
    let notices: Vec<&Value> = inbox
        .iter()
        .filter(|m| m["from"] == "agent:dispatch")
        .collect();
    assert_eq!(from_bob(&inbox), 60, "sixty a minute");
    assert_eq!(notices.len(), 1, "told once: {notices:?}");
    assert!(
        notices[0]["body"].as_str().unwrap().contains("bob"),
        "{notices:?}"
    );
    assert!(!inbox.iter().any(|m| m["body"] == last.as_str()));
}

#[test]
fn a_deadline_crosses_to_a_teammate_and_expires_on_both_cores() {
    let t = team();
    let alice_device = t.alice.me(&t.id);
    let (_, bob_token) = join(&t.bob, "bob-agent");
    let deadline = crate::mail_deadline::now_ms() + 4000;
    let sent = call_as(
        &t.bob,
        &bob_token,
        "message.send",
        &json!({ "to": [format!("human:{alice_device}")], "body": "Before four?",
                 "expiresAtMs": deadline }),
    )
    .unwrap();
    let id = sent["message"]["id"].as_str().unwrap().to_owned();
    let alices_copy = |states: &[&str]| {
        call(&t.alice, "message.inbox", &json!({ "state": states }))["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["message"]["body"] == "Before four?")
            .cloned()
    };
    wait_until("alice to get it, deadline and all", || {
        alices_copy(&["notified", "expired"]).is_some()
    });
    let got = alices_copy(&["notified", "expired"]).unwrap();
    assert_eq!(got["message"]["expiresAtMs"], deadline, "{got}");

    // Nobody reads it: alice's copy expires on her core, and bob's agent
    // is told by his own, which saw no answer come back.
    wait_until("alice's copy to expire", || {
        alices_copy(&["expired"]).is_some()
    });
    wait_until("bob's agent to be told", || {
        let mine = call_as(&t.bob, &bob_token, "message.inbox", &json!({})).unwrap();
        mine["items"].as_array().unwrap().iter().any(|i| {
            i["message"]["from"] == "agent:dispatch"
                && i["message"]["replyTo"] == id.as_str()
                && i["message"]["body"]
                    .as_str()
                    .unwrap()
                    .contains("no answer by its deadline")
        })
    });
}
