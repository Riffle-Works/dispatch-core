//! The built-in Discord gateway, against a fake Discord on localhost: one
//! command sets it up, an agent's question is posted mentioning the person,
//! and their reply comes back as the answer. The token never shows in the
//! API.

use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::common::Session;
use crate::fake_discord::FakeDiscord;
use crate::mail_deadline::{call, call_as, terminal};

fn discord_session(fake: &FakeDiscord) -> Session {
    let mut session = Session::new();
    session
        .env
        .push(("DISPATCH_DISCORD_API".into(), fake.api.clone()));
    session
        .env
        .push(("DISPATCH_DISCORD_GATEWAY".into(), fake.gateway.clone()));
    session
}

fn connect(session: &Session, token: &str, args: &[&str]) -> std::process::Output {
    let mut all = vec!["discord", "connect"];
    all.extend_from_slice(args);
    session
        .command()
        .env("DISCORD_BOT_TOKEN", token)
        .args(&all)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn health(session: &Session) -> Value {
    call(session, "discord.status", &json!({}))["gateway"]["health"].clone()
}

/// Wait until the gateway is connected and reading its mail.
fn wait_healthy(session: &Session) {
    let until = Instant::now() + Duration::from_secs(20);
    while health(session) != "ok" {
        assert!(Instant::now() < until, "never healthy: {}", health(session));
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn one_command_connects_discord_and_a_reply_there_answers_the_question() {
    let fake = FakeDiscord::start();
    let session = discord_session(&fake);
    let _core = session.start_foreground();

    // A wrong token is refused before anything is kept.
    let refused = connect(
        &session,
        "wrong",
        &["--channel", "4242", "--person", "hadi=111"],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("refused the bot token"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert_eq!(
        call(&session, "discord.status", &json!({}))["configured"],
        false
    );

    let out = connect(
        &session,
        "tok-secret",
        &["--channel", "4242", "--person", "hadi=111"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("ext:discord/hadi"));

    // It identifies with Discord and reads its mail.
    wait_healthy(&session);
    let status = call(&session, "discord.status", &json!({}));
    assert_eq!(
        status["people"][0]["address"], "ext:discord/hadi",
        "{status}"
    );
    assert!(
        !status.to_string().contains("tok-secret"),
        "the token stays out of the API"
    );
    assert_eq!(
        fake.identified.lock().unwrap()[0]["d"]["token"],
        "tok-secret"
    );

    // An agent's question is posted, mentioning only the person.
    let (asker, _) = terminal(&session);
    let sent = call_as(
        &session,
        &asker,
        "message.send",
        &json!({ "to": ["ext:discord/hadi"], "body": "Ship today?", "kind": "question",
                 "blocking": true, "choices": ["yes", "no"] }),
    );
    let question = sent["message"]["id"].as_str().unwrap().to_owned();
    let post = fake
        .wait_for(15, |t| {
            t.method == "POST" && t.path == "/api/channels/4242/messages"
        })
        .expect("the question was never posted");
    assert_eq!(post.auth, "Bot tok-secret");
    let content = post.body["content"].as_str().unwrap();
    assert!(content.starts_with("<@111> **"), "{content}");
    assert!(content.contains("Ship today?") && content.contains("`yes` | `no`"));
    assert_eq!(
        post.body["allowed_mentions"],
        json!({ "parse": [], "users": ["111"] })
    );

    // Their reply in Discord is the answer, from their address, with its choice.
    fake.say("4242", "111", "Yes!", "1001");
    let waited = call_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": question, "timeoutMs": 15000 }),
    );
    assert_eq!(waited["state"], "answered", "{waited}");
    assert_eq!(waited["answer"]["from"], "ext:discord/hadi");
    assert_eq!(waited["answer"]["choice"], "yes");
    assert_eq!(waited["answer"]["origin"], "gateway");
    assert!(
        fake.wait_for(10, |t| t.method == "PUT" && t.path.contains("/reactions/"))
            .is_some(),
        "the reply is marked as carried"
    );

    // Someone it does not speak for is not carried.
    fake.say("4242", "555", "No", "1001");
    std::thread::sleep(Duration::from_millis(800));
    let thread = call_as(
        &session,
        &asker,
        "message.thread",
        &json!({ "message": question }),
    );
    assert_eq!(thread["messages"].as_array().unwrap().len(), 2, "{thread}");

    // Disconnecting forgets it.
    let gone = call(&session, "discord.disconnect", &json!({}));
    assert_eq!(gone["configured"], false, "{gone}");
    assert!(gone["gateway"].is_null());
}

#[test]
fn only_whom_a_question_was_written_to_answers_it_and_only_where_it_was_posted() {
    let fake = FakeDiscord::start();
    let session = discord_session(&fake);
    let _core = session.start_foreground();
    let args = [
        "--channel",
        "4242",
        "--person",
        "hadi=111",
        "--person",
        "wyat=222",
    ];
    let out = connect(&session, "tok-secret", &args);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    wait_healthy(&session);
    let (asker, _) = terminal(&session);
    let sent = call_as(
        &session,
        &asker,
        "message.send",
        &json!({ "to": ["ext:discord/hadi"], "body": "Ship?", "kind": "question",
                 "blocking": true, "choices": ["yes", "no"] }),
    );
    let question = sent["message"]["id"].as_str().unwrap().to_owned();
    fake.wait_for(15, |t| t.method == "POST")
        .expect("the question was never posted");
    let thread = || {
        call_as(
            &session,
            &asker,
            "message.thread",
            &json!({ "message": question }),
        )["messages"]
            .as_array()
            .unwrap()
            .clone()
    };

    // Someone else it speaks for: their words join the thread, not as the answer.
    fake.say("4242", "222", "yes", "1001");
    let until = Instant::now() + Duration::from_secs(10);
    while thread().len() < 2 {
        assert!(Instant::now() < until, "wyat's words never arrived");
        std::thread::sleep(Duration::from_millis(100));
    }
    let aside = &thread()[1];
    assert_eq!(aside["from"], "ext:discord/wyat");
    assert_eq!(aside["kind"], "message", "{aside}");
    let waiting = call_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": question, "timeoutMs": 300 }),
    );
    assert_eq!(waiting["state"], "waiting", "{waiting}");

    // A reply in a channel it does not post in is not carried.
    fake.say("999", "111", "no", "1001");
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(thread().len(), 2);

    // The person it was written to answers it.
    fake.say("4242", "111", "No.", "1001");
    let waited = call_as(
        &session,
        &asker,
        "message.wait",
        &json!({ "message": question, "timeoutMs": 15000 }),
    );
    assert_eq!(waited["state"], "answered", "{waited}");
    assert_eq!(waited["answer"]["from"], "ext:discord/hadi");
    assert_eq!(waited["answer"]["choice"], "no");
}
