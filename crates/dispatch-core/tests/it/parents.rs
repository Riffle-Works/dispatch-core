//! Step 12: a program started inside a terminal is its child.

use serde_json::{Value, json};

use crate::common::{BIN, Session, wait_for};

fn terminal(session: &Session, id: &str) -> Value {
    session.run_json(&["terminal", "get", id])
}

#[test]
fn ending_a_parent_ends_its_children_unless_they_were_started_to_outlive_it() {
    let session = Session::new();
    let _core = session.start_foreground();
    let dir = session.home.path();
    // The parent starts three children with its own session token, then waits.
    let asker = dir.join("asker.sh");
    // "OK?" in base64, as the status signal carries messages.
    std::fs::write(
        &asker,
        "printf '\\033]7501;state=blocked:msg=T0s/\\033\\\\'; exec sleep 1000\n",
    )
    .unwrap();
    let script = dir.join("parent.sh");
    std::fs::write(
        &script,
        format!(
            "{BIN} terminal run 'exec sleep 1000' --json > {d}/c1\n\
             {BIN} terminal run --outlive 'exec sleep 1000' --json > {d}/c2\n\
             {BIN} terminal run --name asker 'sh {d}/asker.sh' --json > {d}/c3\n\
             touch {d}/ready\n\
             exec sleep 1000\n",
            d = dir.display()
        ),
    )
    .unwrap();
    let parent = session.run_json(&["terminal", "run", &format!("sh {}", script.display())]);
    let parent_id = parent["id"].as_str().unwrap().to_owned();
    wait_for(|| dir.join("ready").exists());
    // When a child's `terminal run` fails (seen once on a loaded CI runner),
    // say what it printed and what the core logged instead of a bare unwrap.
    let child = |file: &str| -> String {
        let text = std::fs::read_to_string(dir.join(file)).unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or_else(|e| {
            panic!(
                "{file} is not JSON ({e}): {text:?}\ncore log:\n{}",
                session.log()
            )
        });
        v["id"].as_str().unwrap().to_owned()
    };
    let (c1, c2, c3) = (child("c1"), child("c2"), child("c3"));
    assert_eq!(terminal(&session, &c1)["parent"], parent_id.as_str());
    assert_eq!(terminal(&session, &c2)["outlive"], true);

    // The parent hears that a child needs it.
    let address = session.run_json(&["session", "get", &parent_id])["address"].clone();
    let inbox = |states: &[&str]| {
        session.run_json(&[
            "call",
            "message.inbox",
            &json!({ "recipient": address, "state": states }).to_string(),
        ])["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["message"]["body"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    wait_for(|| {
        inbox(&["notified"])
            .iter()
            .any(|b| b.contains("asker) is blocked and needs you: OK?"))
    });

    session.run_json(&["terminal", "kill", &parent_id]);
    wait_for(|| terminal(&session, &c1)["state"] == "ended");
    wait_for(|| terminal(&session, &c3)["state"] == "ended");
    assert_eq!(terminal(&session, &c1)["reason"], "killed");
    assert_eq!(
        terminal(&session, &c2)["state"],
        "live",
        "it was started to outlive its parent"
    );
    // The parent is gone, so the news of its children waits for it.
    wait_for(|| {
        inbox(&["held"])
            .iter()
            .any(|b| b.contains(&format!("{c1} was killed")))
    });
    session.run_json(&["terminal", "kill", &c2]);
}

#[test]
fn a_session_acts_only_on_terminals_it_started() {
    let session = Session::new();
    let _core = session.start_foreground();
    let (a, token) = session.token_terminal();
    let other = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let other_id = other["id"].as_str().unwrap();
    let mine = session.run_as(&token, &["terminal", "run", "exec sleep 1000", "--json"]);
    assert!(mine.status.success());
    let mine: Value = serde_json::from_slice(&mine.stdout).unwrap();
    assert_eq!(mine["parent"], a.as_str());

    let refused = session.run_as(&token, &["terminal", "read", other_id]);
    assert_eq!(refused.status.code(), Some(77));
    let listed = session.run_as(&token, &["terminal", "list", "--json"]);
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let ids: Vec<&str> = listed["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert!(!ids.contains(&other_id), "{ids:?}");
    let killed = session.run_as(&token, &["terminal", "kill", mine["id"].as_str().unwrap()]);
    assert!(killed.status.success());
    session.run_json(&["terminal", "kill", other_id]);
    session.run_json(&["terminal", "kill", &a]);
}
