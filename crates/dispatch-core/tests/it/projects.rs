//! Step 9: a subscriber sees a project appear and disappear, in order.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;

use serde_json::{Value, json};

use crate::common::Session;

fn read(reader: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}

/// The next `event` notification, skipping heartbeats.
fn next_event(reader: &mut BufReader<UnixStream>) -> Value {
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

    let stream = UnixStream::connect(session.socket()).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}}"#
    )
    .unwrap();
    let snapshot = read(&mut reader)["result"].clone();
    assert_eq!(
        snapshot,
        json!({ "seq": 0, "projects": [], "tasks": [], "claims": [], "docs": [], "memory": [] })
    );

    let added = session.run_json(&["call", "project.add", &json!({ "path": path }).to_string()]);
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
    assert_eq!(
        again,
        json!({ "seq": 2, "projects": [], "tasks": [], "claims": [], "docs": [], "memory": [] })
    );
}

#[test]
fn projects_survive_a_restart() {
    let session = Session::new();
    let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let params = json!({ "path": folder.path(), "name": "kept" }).to_string();
    let added = session.run_json(&["call", "project.add", &params]);
    session.run_json(&["core", "restart"]);
    let list = session.run_json(&["call", "project.list"]);
    assert_eq!(list["projects"], json!([added]));
}
