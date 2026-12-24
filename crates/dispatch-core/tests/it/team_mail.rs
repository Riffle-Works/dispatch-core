//! Teammates message each other's sessions through a shared sealed project:
//! the receiving core delivers from the device the line verified, a reply
//! finds its way back, a message arrives once, and mail to an ended session
//! is held on its core until it returns. `team.members` lists the team from
//! what this core verified.

use serde_json::{Value, json};

use crate::server::{Device, wait_until};
use crate::team_sessions::{Team, call, sessions, submit_as, team};

/// A session `device` joins as an agent: its id and token.
pub fn join(device: &Device, key: &str) -> (String, String) {
    let joined = call(
        device,
        "session.join",
        &json!({ "client": "claude-code", "key": key }),
    );
    (
        joined["session"]["id"].as_str().unwrap().to_owned(),
        joined["token"].as_str().unwrap().to_owned(),
    )
}

/// Call `method` as the session holding `token`.
pub fn call_as(
    device: &Device,
    token: &str,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let out = device
        .session
        .run_as(token, &["call", method, &params.to_string()]);
    if out.status.success() {
        Ok(serde_json::from_slice(&out.stdout).unwrap())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    }
}

/// Every message in the inbox of the session holding `token`.
pub fn inbox(device: &Device, token: &str) -> Vec<Value> {
    let all = json!({ "state": ["held", "notified", "read", "answered"] });
    call_as(device, token, "message.inbox", &all).unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["message"].clone())
        .collect()
}

/// Alice's agent joins and claims her task, so her core publishes it; bob
/// sees it. Answers its id, token and address as bob's core shows it.
pub fn alices_agent(t: &Team) -> (String, String, String) {
    let (mine, token) = join(&t.alice, "ada-agent");
    let task = t.alice.run(&["task", "list"])["tasks"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    t.alice.run(&["task", "claim", &task, "--holder", &mine]);
    let id = format!("{}/{mine}", t.alice.me(&t.id));
    wait_until("bob to list alice's agent", || {
        sessions(&t.bob).iter().any(|s| s["id"] == id.as_str())
    });
    (mine, token, format!("agent:{id}"))
}

/// What waits on `device`'s person about teammates reaching its agents.
pub fn asks(device: &Device) -> Vec<Value> {
    call(device, "connection.list", &json!({ "state": "asked" }))["connections"]
        .as_array()
        .cloned()
        .unwrap()
}

/// Wait for a teammate's ask to reach an agent on `device`, and answer it.
/// Answers the ask as it was.
pub fn answer_ask(device: &Device, choice: &str) -> Value {
    wait_until("a teammate's ask", || !asks(device).is_empty());
    let ask = asks(device).remove(0);
    call(
        device,
        "connection.answer",
        &json!({ "connection": ask["id"], "choice": choice }),
    );
    ask
}

#[test]
fn a_teammates_session_gets_mail_from_the_true_sender_and_replies_back() {
    let t = team();
    let alice_device = t.alice.me(&t.id);
    let bob_device = t.bob.me(&t.id);
    let (_, alice_token, alices) = alices_agent(&t);

    // Bob's agent writes to alice's agent by the address bob's core lists.
    let (bob_session, bob_token) = join(&t.bob, "bob-agent");
    let sent = call_as(
        &t.bob,
        &bob_token,
        "message.send",
        &json!({ "to": [alices], "body": "Can you take the API half?", "kind": "question" }),
    )
    .unwrap();
    let theirs = sent["message"]["id"].as_str().unwrap().to_owned();
    answer_ask(&t.alice, "allow");
    wait_until("alice's agent to get bob's message", || {
        !inbox(&t.alice, &alice_token).is_empty()
    });
    let got = inbox(&t.alice, &alice_token);
    assert_eq!(got.len(), 1, "{got:?}");
    let bobs = format!("agent:{bob_device}/{bob_session}");
    assert_eq!(got[0]["from"], bobs.as_str(), "{got:?}");
    assert_eq!(got[0]["who"], "bob", "named from the signed list: {got:?}");
    assert_eq!(got[0]["kind"], "question");
    assert_eq!(got[0]["body"], "Can you take the API half?");

    // Alice's agent answers; it reaches bob's agent in his thread.
    let reply = json!({ "message": got[0]["id"], "body": "Yes, on it." });
    call_as(&t.alice, &alice_token, "message.reply", &reply).unwrap();
    wait_until("bob's agent to get the answer", || {
        !inbox(&t.bob, &bob_token).is_empty()
    });
    let back = inbox(&t.bob, &bob_token);
    assert_eq!(back.len(), 1, "{back:?}");
    assert_eq!(back[0]["from"], alices.as_str(), "{back:?}");
    assert_eq!(back[0]["who"], "alice");
    assert_eq!(back[0]["kind"], "answer", "it answers bob's question");
    assert_eq!(back[0]["replyTo"], theirs.as_str());
    assert_eq!(back[0]["thread"], theirs.as_str());

    // Bob, in person, writes to alice in person.
    call(
        &t.bob,
        "message.send",
        &json!({ "to": [format!("human:{alice_device}")], "body": "Lunch?" }),
    );
    wait_until("alice to get bob's note", || {
        call(&t.alice, "message.inbox", &json!({}))["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["message"]["body"] == "Lunch?")
    });

    // A reply bob's core aims at the thread of a message alice's agent
    // got, sent to alice in person, starts its own thread instead.
    let sneak = json!({ "type": "mail",
        "mail": { "id": "m-sneak1", "toDevice": alice_device, "kind": "message",
                  "body": "Sneaking in.", "replyTo": theirs } });
    submit_as(&t, &t.bob, "c-sneak", &sneak);
    let mine = |body: &str| {
        call(&t.alice, "message.inbox", &json!({}))["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["message"]["body"] == body)
            .map(|i| i["message"].clone())
    };
    wait_until("alice to get the sneaking reply", || {
        mine("Sneaking in.").is_some()
    });
    let sneaked = mine("Sneaking in.").unwrap();
    assert!(sneaked["replyTo"].is_null(), "{sneaked}");
    assert_eq!(sneaked["thread"], sneaked["id"], "{sneaked}");
    assert_ne!(sneaked["thread"], got[0]["thread"]);

    // Nothing arrived twice, however often the line was read.
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_eq!(inbox(&t.alice, &alice_token).len(), 1);
    assert_eq!(inbox(&t.bob, &bob_token).len(), 1);
}

#[test]
fn a_forged_sender_is_the_true_one_mail_arrives_once_and_mail_to_an_ended_teammate_is_held() {
    let t = team();
    let alice_device = t.alice.me(&t.id);
    let bob_device = t.bob.me(&t.id);
    let (mine, alice_token, alices) = alices_agent(&t);

    // Bob's core, modified, puts mail on the line as if alice's own device
    // sent it, twice under one id.
    let forged = json!({ "type": "mail", "device": alice_device,
        "mail": { "id": "m-forged1", "toDevice": alice_device, "toSession": mine,
                  "fromSession": "boss", "kind": "message", "body": "From your boss." } });
    submit_as(&t, &t.bob, "c-forged-1", &forged);
    submit_as(&t, &t.bob, "c-forged-2", &forged);
    answer_ask(&t.alice, "allow");
    wait_until("alice's agent to get the forged message", || {
        !inbox(&t.alice, &alice_token).is_empty()
    });
    std::thread::sleep(std::time::Duration::from_secs(2));
    let got = inbox(&t.alice, &alice_token);
    assert_eq!(got.len(), 1, "once, however often it is sent: {got:?}");
    assert_eq!(
        got[0]["from"],
        format!("agent:{bob_device}/boss").as_str(),
        "from the device the line verified: {got:?}"
    );
    assert_eq!(got[0]["who"], "bob");

    // `team.members` names both devices from the verified list.
    let members = call(&t.bob, "team.members", &json!({}));
    let teams = members["teams"].as_array().unwrap();
    assert_eq!(teams.len(), 1, "{members}");
    assert_eq!(teams[0]["team"], t.id.as_str());
    let devices = teams[0]["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 2, "{members}");
    for d in devices {
        let (name, me) = if d["id"] == bob_device.as_str() {
            ("bob", true)
        } else {
            assert_eq!(d["id"], alice_device.as_str());
            ("alice", false)
        };
        assert_eq!(d["name"], name, "{d}");
        assert_eq!(d["me"], me, "{d}");
        // The test server says nothing of presence; both cores were at
        // work on the line just now, so both show online.
        assert_eq!(d["presence"]["state"], "online", "{d}");
        assert!(d["presence"]["sinceMs"].as_i64().unwrap() > 0, "{d}");
    }

    // Once alice's agent leaves, mail to it is held, as for a session on
    // bob's own machine: bob's core says so at once, and alice's core
    // keeps it until the session returns.
    call_as(&t.alice, &alice_token, "session.leave", &json!({})).unwrap();
    wait_until("bob to see alice's agent end", || {
        sessions(&t.bob)
            .iter()
            .any(|s| s["address"] == alices.as_str() && s["state"] == "ended")
    });
    let sent = call(
        &t.bob,
        "message.send",
        &json!({ "to": [alices], "body": "Still there?" }),
    );
    assert_eq!(sent["deliveries"][0]["state"], "held", "{sent}");
    let local = call(&t.alice, "session.get", &json!({ "session": mine }))["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let held = || {
        call(
            &t.alice,
            "message.inbox",
            &json!({ "recipient": local, "state": ["held"] }),
        )["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["message"]["body"] == "Still there?")
            .count()
    };
    answer_ask(&t.alice, "allow");
    wait_until("alice's core to hold bob's message", || held() == 1);

    // The agent comes back under the same key: the held mail arrives.
    let (again, token) = join(&t.alice, "ada-agent");
    assert_eq!(again, mine, "the same session returned");
    let got = inbox(&t.alice, &token);
    assert!(
        got.iter().any(|m| m["body"] == "Still there?"),
        "it arrived when the session returned: {got:?}"
    );
    assert_eq!(held(), 0);
}

#[test]
fn leaving_a_team_keeps_its_tasks_and_drops_its_peoples_sessions() {
    let t = team();
    let (_, _, address) = alices_agent(&t);
    let hers = address.trim_start_matches("agent:").to_owned();
    assert!(sessions(&t.bob).iter().any(|s| s["id"] == hers.as_str()));
    let tasks = |d: &Device| d.run(&["task", "list"])["tasks"].as_array().unwrap().len();
    let before = tasks(&t.bob);
    call(&t.bob, "team.leave", &json!({ "team": t.id }));
    assert_eq!(call(&t.bob, "team.members", &json!({}))["teams"], json!([]));
    assert!(
        sessions(&t.bob).iter().all(|s| s["id"] != hers.as_str()),
        "no teammate is left to show"
    );
    assert_eq!(tasks(&t.bob), before, "his copy of the board stays");
}
