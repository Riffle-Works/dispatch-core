//! Step 9: a subscriber sees a project appear and disappear, in order.

use std::io::{BufRead, BufReader, Write};
use terminals::platform::Stream;

use serde_json::{Value, json};

use crate::common::Session;

fn read(reader: &mut BufReader<Stream>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// The next `event` notification, skipping heartbeats.
fn next_event(reader: &mut BufReader<Stream>) -> Value {
    loop {
        let message = read(reader);
        if message["method"] == "event" {
            return message["params"].clone();
        }
    }
}

#[test]
fn a_subscriber_sees_a_project_appear_and_disappear_in_order() {
    let session = Session::new();
    session.run_json(&["call", "core.status"]);
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let path = folder.path().canonicalize().unwrap();

    let (mut reader, mut writer) = session.operator_socket();
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}}"#
    )
    .unwrap();
    let snapshot = read(&mut reader)["result"].clone();
    assert_eq!(snapshot["seq"], 0);
    assert_eq!(snapshot["projects"], json!([]));

    let mut added =
        session.run_json(&["call", "project.add", &json!({ "path": path }).to_string()]);
    // The answer is the project, and a notice about its missing config.
    assert!(added["notice"].is_string());
    added.as_object_mut().unwrap().remove("notice");
    session.run_json(&[
        "call",
        "project.remove",
        &json!({ "project": added["id"] }).to_string(),
    ]);

    let first = next_event(&mut reader);
    assert_eq!(first["seq"], 1);
    assert_eq!(first["type"], "project.added");
    assert_eq!(first["project"], added);
    let second = next_event(&mut reader);
    assert_eq!(second["seq"], 2);
    assert_eq!(second["type"], "project.removed");
    assert_eq!(second["id"], added["id"]);

    // A fresh snapshot agrees with applying the events.
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":2,"method":"events.subscribe"}}"#
    )
    .unwrap();
    let again = loop {
        let message = read(&mut reader);
        if message["id"] == 2 {
            break message["result"].clone();
        }
    };
    assert_eq!(again["seq"], 2);
    assert_eq!(again["projects"], json!([]));
}

#[test]
fn projects_survive_a_restart() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let params = json!({ "path": folder.path(), "name": "kept" }).to_string();
    let mut added = session.run_json(&["call", "project.add", &params]);
    added.as_object_mut().unwrap().remove("notice");
    session.run_json(&["core", "restart"]);
    let list = session.run_json(&["call", "project.list"]);
    assert_eq!(list["projects"], json!([added]));
}

#[test]
fn adding_a_project_without_a_config_says_how_to_add_one() {
    let session = Session::new();
    let bare = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let out = session.run(&["project", "add", bare.path().to_str().unwrap()]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("no checks"), "{text}");
    assert!(text.contains("verifySteps:"), "{text}");

    let configured = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    std::fs::create_dir(configured.path().join(".dispatch")).unwrap();
    std::fs::write(configured.path().join(".dispatch/config.yml"), "{}\n").unwrap();
    let added = session.run_json(&["project", "add", configured.path().to_str().unwrap()]);
    assert!(added.get("notice").is_none(), "{added:#}");
    assert!(
        added["id"].is_string(),
        "the project's fields stay: {added:#}"
    );
}
