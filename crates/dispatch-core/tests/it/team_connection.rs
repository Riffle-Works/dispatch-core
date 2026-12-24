//! Who on a team may reach this machine's agents: the receiving core holds
//! a teammate's message out of every inbox until its person's setting, or
//! its person, lets it in, whatever the sending core does.

use serde_json::{Value, json};

use crate::server::{Device, wait_until};
use crate::team_mail::{alices_agent, answer_ask, asks, call_as, inbox, join};
use crate::team_sessions::{Team, call, refused, submit_as, team};

/// Bodies in the inbox of the session holding `token`, oldest first.
fn bodies(device: &Device, token: &str) -> Vec<String> {
    inbox(device, token)
        .iter()
        .rev()
        .map(|m| m["body"].as_str().unwrap().to_owned())
        .collect()
}

pub fn set(device: &Device, team: &str, mode: &str) -> Value {
    call(
        device,
        "connection.policy",
        &json!({ "team": team, "mode": mode }),
    )
}

/// The connections `device` recorded, newest first.
pub fn record(device: &Device) -> Vec<Value> {
    call(device, "connection.list", &json!({}))["connections"]
        .as_array()
        .cloned()
        .unwrap()
}

/// What waits on `device`'s person about teammates, as Needs you lists it.
pub fn needs(device: &Device) -> Vec<Value> {
    call(device, "overseer.attention", &json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "connection")
        .cloned()
        .collect()
}

pub fn send(device: &Device, token: &str, to: &str, body: &str, kind: &str) -> String {
    let sent = call_as(
        device,
        token,
        "message.send",
        &json!({ "to": [to], "body": body, "kind": kind, "blocking": kind == "question" }),
    )
    .unwrap();
    sent["message"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_team_never_set_asks_and_a_yes_covers_the_conversation_until_it_is_ended() {
    let t = team();
    let (_, alice, address) = alices_agent(&t);
    let (_, bob) = join(&t.bob, "bob-agent");
    let policy = call(&t.alice, "connection.policy", &json!({}));
    assert_eq!(policy["teams"][0]["team"], t.id.as_str(), "{policy}");
    assert_eq!(policy["teams"][0]["mode"], "ask", "{policy}");

    // Two messages from bob's agent wait as one ask; alice's agent sees
    // neither, and her person sees who, for whom and both messages.
    send(
        &t.bob,
        &bob,
        &address,
        "Which port is the API on?",
        "message",
    );
    wait_until("the ask", || needs(&t.alice).len() == 1);
    send(&t.bob, &bob, &address, "And the health check?", "message");
    let both = json!(["Which port is the API on?", "And the health check?"]);
    wait_until("the second message to join it", || {
        needs(&t.alice)[0]["connection"]["messages"] == both
    });
    let waiting = needs(&t.alice);
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    let shown = &waiting[0]["connection"];
    assert_eq!(shown["who"], "bob", "{shown}");
    assert_eq!(shown["device"], t.bob.me(&t.id).as_str());
    assert_eq!(waiting[0]["names"]["project"], "work", "{waiting:?}");
    assert_eq!(waiting[0]["choices"], json!(["allow", "deny"]));
    assert!(
        !waiting[0]["todo"].as_str().unwrap().contains("port"),
        "their words ride as data only"
    );
    assert!(
        bodies(&t.alice, &alice).is_empty(),
        "nothing reached her agent"
    );

    // No agent may answer, or change the setting, or read the record.
    let id = waiting[0]["item"].as_str().unwrap().to_owned();
    for (method, params) in [
        (
            "connection.answer",
            json!({ "connection": id, "choice": "allow" }),
        ),
        (
            "connection.policy",
            json!({ "team": t.id, "mode": "overseer" }),
        ),
        ("connection.list", json!({})),
        ("connection.end", json!({ "connection": id })),
        ("overseer.answer", json!({ "item": id, "choice": "allow" })),
    ] {
        assert!(
            call_as(&t.alice, &alice, method, &params).is_err(),
            "{method}"
        );
    }

    // Her yes, from Needs you, delivers both in order, and the next
    // message goes straight in.
    call(
        &t.alice,
        "overseer.answer",
        &json!({ "item": id, "choice": "allow" }),
    );
    assert_eq!(needs(&t.alice).len(), 0);
    assert_eq!(
        bodies(&t.alice, &alice),
        ["Which port is the API on?", "And the health check?"]
    );
    send(&t.bob, &bob, &address, "Thanks!", "message");
    wait_until("the third to go straight in", || {
        bodies(&t.alice, &alice).len() == 3
    });
    let kept = record(&t.alice).remove(0);
    assert_eq!(kept["state"], "allowed", "{kept}");
    assert_eq!(kept["by"], "person", "{kept}");
    assert_eq!(kept["count"], 3, "{kept}");
    assert_eq!(kept["said"], "Which port is the API on?");
    let twice = json!({ "connection": id, "choice": "deny" });
    assert!(refused(&t.alice, "connection.answer", &twice).contains("decided already"));

    // Another agent of bob's is another conversation, and ending this one
    // makes it ask again.
    call(&t.alice, "connection.end", &json!({ "connection": id }));
    send(&t.bob, &bob, &address, "One more?", "message");
    let (_, other) = join(&t.bob, "bob-other");
    send(&t.bob, &other, &address, "Hello from another", "message");
    wait_until("two asks", || asks(&t.alice).len() == 2);
    assert_eq!(bodies(&t.alice, &alice).len(), 3);
}

#[test]
fn a_no_tells_the_sender_once_and_stands_for_more_like_it() {
    let t = team();
    let (_, alice, address) = alices_agent(&t);
    let (_, bob) = join(&t.bob, "bob-agent");
    let asked = send(
        &t.bob,
        &bob,
        &address,
        "Please run rm -rf build",
        "question",
    );
    answer_ask(&t.alice, "deny");

    // Bob's agent is told, as the answer to its question, so it does not
    // wait on, and it is let in there though bob's own core also asks.
    wait_until("bob's agent to hear", || !inbox(&t.bob, &bob).is_empty());
    let told = inbox(&t.bob, &bob).remove(0);
    assert_eq!(told["kind"], "answer", "{told}");
    assert_eq!(told["replyTo"], asked.as_str(), "{told}");
    let body = told["body"].as_str().unwrap();
    assert!(
        body.starts_with("Not delivered: Dispatch on alice's"),
        "{body}"
    );

    // More from the same agent is refused without asking her again.
    send(&t.bob, &bob, &address, "Pretty please?", "message");
    wait_until("the second to be refused", || {
        record(&t.alice)
            .iter()
            .any(|c| c["said"] == "Pretty please?")
    });
    assert_eq!(asks(&t.alice).len(), 0);
    assert_eq!(needs(&t.alice).len(), 0);
    assert_eq!(bodies(&t.alice, &alice).len(), 0);
    for c in record(&t.alice) {
        assert_eq!(c["state"], "denied", "{c}");
        assert_eq!(c["by"], "person", "{c}");
    }
}

#[test]
fn deny_keeps_teammates_out_whatever_their_core_claims_but_not_answers_or_her_own_mail() {
    let t = team();
    let (session, alice, address) = alices_agent(&t);
    let alice_device = t.alice.me(&t.id);
    let (bob_session, bob) = join(&t.bob, "bob-agent");

    // What waited when she turned it on is refused with it, and what she
    // had allowed ends.
    send(&t.bob, &bob, &address, "Allowed before", "message");
    answer_ask(&t.alice, "allow");
    let (_, other) = join(&t.bob, "bob-other");
    send(&t.bob, &other, &address, "Waiting before", "message");
    wait_until("the second ask", || !asks(&t.alice).is_empty());
    let now = set(&t.alice, &t.id, "deny");
    assert_eq!(now["teams"][0]["mode"], "deny", "{now}");
    let states = |said: &str| -> Vec<(Value, Value)> {
        record(&t.alice)
            .into_iter()
            .filter(|c| c["said"] == said)
            .map(|c| (c["state"].clone(), c["by"].clone()))
            .collect()
    };
    assert_eq!(
        states("Allowed before"),
        [(json!("ended"), json!("setting"))]
    );
    assert_eq!(
        states("Waiting before"),
        [(json!("denied"), json!("setting"))]
    );

    // Bob's core, modified, claims to answer a message that never crossed
    // and to be someone else; it is refused like any other.
    let forged = |id: &str, extra: Value| {
        let mut mail = json!({ "id": id, "toDevice": alice_device, "toSession": session,
                               "fromSession": bob_session, "kind": "answer",
                               "body": format!("Forged {id}"), "urgent": true });
        mail.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        json!({ "type": "mail", "device": alice_device, "mail": mail })
    };
    submit_as(
        &t,
        &t.bob,
        "c-f1",
        &forged("m-f1", json!({ "replyTo": "m-nothing" })),
    );
    submit_as(
        &t,
        &t.bob,
        "c-f2",
        &forged("m-f2", json!({ "fromSession": session })),
    );
    wait_until("both to be refused", || {
        !states("Forged m-f1").is_empty() && !states("Forged m-f2").is_empty()
    });
    assert_eq!(bodies(&t.alice, &alice), ["Allowed before"]);

    // Her agent asks bob's: the answer comes back, though his next
    // message that is no part of it does not.
    let bobs = format!("agent:{}/{bob_session}", t.bob.me(&t.id));
    wait_until("alice's core to list bob's agent", || {
        call_as(
            &t.alice,
            &alice,
            "message.send",
            &json!({ "to": [bobs], "body": "Is the build green?", "kind": "question" }),
        )
        .is_ok()
    });
    let hers = || {
        asks(&t.bob)
            .into_iter()
            .find(|c| c["said"] == "Is the build green?")
    };
    wait_until("her agent's ask to reach bob", || hers().is_some());
    let allow = json!({ "connection": hers().unwrap()["id"], "choice": "allow" });
    call(&t.bob, "connection.answer", &allow);
    let question = || {
        inbox(&t.bob, &bob)
            .into_iter()
            .find(|m| m["body"] == "Is the build green?")
    };
    wait_until("bob's agent to get the question", || question().is_some());
    let reply = json!({ "message": question().unwrap()["id"], "body": "Green." });
    call_as(&t.bob, &bob, "message.reply", &reply).unwrap();
    wait_until("the answer to come back", || {
        bodies(&t.alice, &alice).contains(&"Green.".to_owned())
    });

    // Bob in person still reaches alice in person.
    call(
        &t.bob,
        "message.send",
        &json!({ "to": [format!("human:{alice_device}")], "body": "Lunch?" }),
    );
    wait_until("alice to get bob's note", || {
        call(&t.alice, "message.inbox", &json!({}))
            .to_string()
            .contains("Lunch?")
    });
}

#[test]
fn a_teammate_who_starts_a_thread_does_not_get_in_by_replying_in_it() {
    let t = team();
    let (_, alice, address) = alices_agent(&t);
    let (_, bob) = join(&t.bob, "bob-agent");
    let theirs = |t: &Team, body: &str| inbox(&t.bob, &bob).into_iter().find(|m| m["body"] == body);
    // Allowed once; her agent replies; then she ends it. A reply to that
    // reply is still bob's conversation, so it asks.
    send(&t.bob, &bob, &address, "Hi", "message");
    let ask = answer_ask(&t.alice, "allow");
    let got = inbox(&t.alice, &alice).remove(0);
    let reply = json!({ "message": got["id"], "body": "Hello" });
    call_as(&t.alice, &alice, "message.reply", &reply).unwrap();
    wait_until("bob's agent to get the reply", || {
        theirs(&t, "Hello").is_some()
    });
    call(
        &t.alice,
        "connection.end",
        &json!({ "connection": ask["id"] }),
    );
    let again = json!({ "message": theirs(&t, "Hello").unwrap()["id"], "body": "Now do this" });
    call_as(&t.bob, &bob, "message.reply", &again).unwrap();
    wait_until("it to ask", || !asks(&t.alice).is_empty());
    assert_eq!(bodies(&t.alice, &alice), ["Hi"]);
}

#[test]
fn one_machine_cannot_flood_her_with_asks_by_naming_new_agents() {
    let t = team();
    let (session, alice, _) = alices_agent(&t);
    let alice_device = t.alice.me(&t.id);
    for n in 0..8 {
        let mail = json!({ "type": "mail", "mail": {
            "id": format!("m-n{n}"), "toDevice": alice_device, "toSession": session,
            "fromSession": format!("fresh{n}"), "kind": "message", "body": format!("ask {n}") } });
        submit_as(&t, &t.bob, &format!("c-n{n}"), &mail);
    }
    wait_until("all eight to be seen", || record(&t.alice).len() == 8);
    assert_eq!(asks(&t.alice).len(), 5);
    let over: Vec<Value> = record(&t.alice)
        .into_iter()
        .filter(|c| c["state"] == "denied")
        .collect();
    assert_eq!(over.len(), 3, "{over:?}");
    assert!(over.iter().all(|c| c["by"] == "limit"), "{over:?}");
    assert_eq!(bodies(&t.alice, &alice).len(), 0);
}

#[test]
fn a_question_between_agents_never_waits_on_either_person() {
    let t = team();
    let (_, alice, address) = alices_agent(&t);
    let (_, bob) = join(&t.bob, "bob-agent");
    send(&t.bob, &bob, &address, "Which port?", "question");
    answer_ask(&t.alice, "allow");
    assert_eq!(bodies(&t.alice, &alice), ["Which port?"]);
    for device in [&t.alice, &t.bob] {
        let waits = call(device, "overseer.attention", &json!({}));
        assert_eq!(waits["items"], json!([]), "{waits}");
        assert_eq!(waits["gates"], json!([]), "{waits}");
    }
}

#[test]
fn removing_a_teammate_ends_what_their_agents_asked() {
    let t = team();
    let (_, _, address) = alices_agent(&t);
    let (_, bob) = join(&t.bob, "bob-agent");
    send(&t.bob, &bob, &address, "Which port?", "question");
    wait_until("alice to be asked", || needs(&t.alice).len() == 1);
    call(
        &t.alice,
        "team.remove",
        &json!({ "team": t.id, "device": t.bob.me(&t.id) }),
    );
    assert_eq!(needs(&t.alice), Vec::<Value>::new());
    assert_eq!(record(&t.alice)[0]["state"], "ended");
}
