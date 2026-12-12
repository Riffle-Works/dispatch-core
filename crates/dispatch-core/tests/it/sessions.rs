//! Sessions: one record for anything doing work, with what it reported and
//! what the core saw.

use serde_json::Value;

use crate::common::{Session, signal, wait_for};

fn session_of(session: &Session, id: &str) -> Value {
    session.run_json(&["session", "list", "--ended"])["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .cloned()
        .unwrap_or(Value::Null)
}

#[test]
fn a_session_whose_program_is_frozen_becomes_stalled_without_anyone_asking() {
    let session = Session::new();
    let _core = session.start_foreground_with(&[("DISPATCH_STALL_AFTER_MS", "400")]);
    let ticking = session.run_json(&[
        "terminal",
        "run",
        "while true; do echo tick; sleep 0.05; done",
    ]);
    let id = ticking["id"].as_str().unwrap().to_owned();
    let pid = u32::try_from(ticking["pid"].as_u64().unwrap()).unwrap();
    let quiet = session.run_json(&[
        "terminal",
        "run",
        r"printf '\033]7501;state=idle\033\\'; exec sleep 1000",
    ]);
    let quiet_id = quiet["id"].as_str().unwrap().to_owned();

    let s = session_of(&session, &id);
    assert_eq!(s["kind"], "terminal");
    assert_eq!(s["terminal"], id);
    assert!(s["address"].as_str().unwrap().ends_with(&format!("/{id}")));

    std::thread::sleep(std::time::Duration::from_millis(900));
    assert!(
        session_of(&session, &id)["state"].is_null(),
        "ticking renews the lease"
    );
    assert_eq!(
        session_of(&session, &quiet_id)["state"],
        "idle",
        "an idle program is quiet on purpose"
    );

    signal(pid, "STOP");
    wait_for(|| session_of(&session, &id)["state"] == "stalled");
    signal(pid, "CONT");
    wait_for(|| session_of(&session, &id)["state"].is_null());

    session.run_json(&["terminal", "kill", &id]);
    let ended = session_of(&session, &id);
    assert_eq!(ended["state"], "ended");
    assert!(ended["endedAtMs"].is_i64());
    let listed = session.run_json(&["session", "list"]);
    assert!(
        listed["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["id"] != id),
        "ended sessions are listed only when asked"
    );
}

#[test]
fn a_stalled_session_that_calls_again_lifts_its_stall_without_freezing_the_core() {
    // Its call authenticates inside a read of the store; lifting the stall
    // is a write, and taking the store again from there froze every call
    // to the core for good (as after a core restart, which starts every
    // stalled session's lease as long gone).
    let session = Session::new();
    let _core = session.start_foreground_with(&[("DISPATCH_STALL_AFTER_MS", "400")]);
    let (id, token) = session.token_terminal();
    wait_for(|| session_of(&session, &id)["state"] == "stalled");

    let mut call = session
        .command()
        .env("DISPATCH_SESSION_TOKEN", &token)
        .args(["session", "list"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let answered = loop {
        if call.try_wait().unwrap().is_some() {
            break true;
        }
        if std::time::Instant::now() > deadline {
            let _ = call.kill();
            break false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(
        answered,
        "the session's call never came back: the core froze"
    );
    // The core still answers everyone else. (The quiet program stalls
    // again within the lease, so whether the lift shows is a race.)
    assert_eq!(session_of(&session, &id)["id"], id.as_str());
}

#[test]
fn a_label_says_what_a_session_is_working_on() {
    let session = Session::new();
    let _core = session.start_foreground();
    let t = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let id = t["id"].as_str().unwrap();
    let labelled = session.run_json(&["session", "label", id, "fixing the login bug"]);
    assert_eq!(labelled["label"], "fixing the login bug");
    session.run_json(&["terminal", "kill", id]);
}

fn terminal_listed(session: &Session, id: &str) -> bool {
    session.run_json(&["terminal", "list"])["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["id"] == id)
}

#[test]
fn an_ended_session_is_removed_with_its_terminal() {
    let session = Session::new();
    let _core = session.start_foreground();
    let t = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let id = t["id"].as_str().unwrap().to_owned();
    session.run_json(&["terminal", "kill", &id]);
    assert_eq!(session_of(&session, &id)["state"], "ended");

    let removed = session.run_json(&["session", "remove", &id]);
    assert_eq!(removed["session"]["id"], id.as_str());
    assert!(
        removed["stopped"].is_null(),
        "it was already over: {removed}"
    );
    assert!(session_of(&session, &id).is_null(), "the record is gone");
    assert!(!terminal_listed(&session, &id), "its terminal is gone too");
}

#[test]
fn a_live_session_is_refused_without_force_and_stopped_then_removed_with_it() {
    let session = Session::new();
    let _core = session.start_foreground();
    let t = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let id = t["id"].as_str().unwrap().to_owned();
    let pid = u32::try_from(t["pid"].as_u64().unwrap()).unwrap();

    let out = session.run(&["session", "remove", &id]);
    assert!(!out.status.success(), "a live session needs force");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("still live") && err.contains("--force"),
        "{err}"
    );
    assert!(crate::common::alive(pid), "refused means untouched");
    assert!(!session_of(&session, &id).is_null());

    let removed = session.run_json(&["session", "remove", &id, "--force"]);
    assert_eq!(removed["stopped"], "terminal", "{removed}");
    wait_for(|| !crate::common::alive(pid));
    assert!(session_of(&session, &id).is_null());
    assert!(!terminal_listed(&session, &id));
}

fn join(session: &Session, key: &str) -> String {
    let params = format!(r#"{{"client":"claude-code","key":"{key}"}}"#);
    session.run_json(&["call", "session.join", &params])["session"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_stalled_agent_session_is_removed_without_force() {
    let session = Session::new();
    let _core = session.start_foreground_with(&[("DISPATCH_STALL_AFTER_MS", "400")]);
    let id = join(&session, "quiet");
    wait_for(|| session_of(&session, &id)["state"] == "stalled");
    let removed = session.run_json(&["session", "remove", &id]);
    assert!(removed["stopped"].is_null(), "{removed}");
    assert!(session_of(&session, &id).is_null());
}

#[test]
fn a_live_agent_session_is_forgotten_only_with_force() {
    let session = Session::new();
    let _core = session.start_foreground();
    let id = join(&session, "busy");
    let out = session.run(&["session", "remove", &id]);
    assert!(!out.status.success(), "a live agent needs force");
    assert!(!session_of(&session, &id).is_null());
    let removed = session.run_json(&["session", "remove", &id, "--force"]);
    assert_eq!(removed["stopped"], "forgotten", "{removed}");
    assert!(session_of(&session, &id).is_null());
}
