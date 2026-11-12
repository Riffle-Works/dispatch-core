//! Step 6: the same request gives the same answer over the socket and
//! through `dispatch-core connect`.

use std::os::unix::fs::PermissionsExt;

use crate::common::{Session, json_lines};
use serde_json::json;

const REQUESTS: &[&str] = &[
    r#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{}}"#,
    r#"{"jsonrpc":"2.0","id":2,"method":"no.such","params":{}}"#,
    r#"{"jsonrpc":"2.0","id":3,"method":"events.subscribe","params":{"x":1}}"#,
    "{not json",
];

#[test]
fn the_socket_and_connect_give_the_same_answers() {
    let session = Session::new();
    let _core = session.start_foreground();
    for request in REQUESTS {
        let over_socket = session.socket_request(request);
        let out = session.run_with_stdin(&["connect"], &format!("{request}\n"));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let over_connect = json_lines(&out.stdout);
        assert_eq!(over_connect.len(), 1, "one answer for {request}");
        assert_eq!(over_socket, over_connect[0], "for {request}");
    }
}

#[test]
fn connect_answers_requests_in_order_and_ends_when_stdin_does() {
    let session = Session::new();
    let _core = session.start_foreground();
    let input: String = (1..=50)
        .map(|id| format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"no.such"}}"#) + "\n")
        .collect();
    let out = session.run_with_stdin(&["connect"], &input);
    let ids: Vec<i64> = json_lines(&out.stdout)
        .iter()
        .map(|m| m["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, (1..=50).collect::<Vec<_>>());
}

#[test]
fn plain_line_mode_takes_a_method_and_optional_params() {
    let session = Session::new();
    let _core = session.start_foreground();
    let out = session.run_with_stdin(&["connect"], "events.subscribe\nevents.subscribe {}\n");
    let answers = json_lines(&out.stdout);
    let results: Vec<_> = answers
        .iter()
        .filter(|m| m.get("result").is_some())
        .collect();
    assert_eq!(results.len(), 2, "{answers:?}");
    assert_eq!(results[0]["id"], 1);
    assert_eq!(
        results[0]["result"],
        json!({ "seq": 0, "projects": [], "tasks": [], "claims": [], "docs": [], "memory": [] })
    );
}

#[test]
fn the_state_directory_is_private() {
    let session = Session::new();
    let _core = session.start_foreground();
    let mode = std::fs::metadata(session.dir())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[test]
fn connect_starts_the_core_when_none_runs() {
    let session = Session::new();
    let out = session.run_with_stdin(&["connect"], "core.status\n");
    let answers = json_lines(&out.stdout);
    assert_eq!(answers[0]["result"]["session"], "test", "{answers:?}");
    session.run(&["core", "stop"]);
}
