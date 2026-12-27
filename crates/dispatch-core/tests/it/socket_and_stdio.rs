//! Step 6: the same request gives the same answer over the socket and
//! through `dispatch-core connect`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::common::{BIN, Session, json_lines};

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
fn the_state_directory_is_private() {
    let session = Session::new();
    let _core = session.start_foreground();
    assert!(terminals::platform::is_private(&session.dir()).unwrap());
}

#[test]
fn connect_starts_the_core_when_none_runs() {
    let session = Session::new();
    let out = session.run_with_stdin(&["connect"], "core.status\n");
    let answers = json_lines(&out.stdout);
    assert_eq!(answers[0]["result"]["session"], "test", "{answers:?}");
    assert_eq!(answers[0]["id"], 1, "plain lines are numbered: {answers:?}");
    session.run(&["core", "stop"]);
}

#[test]
fn connect_lets_go_of_a_pipe_it_was_handed_by_accident() {
    let session = Session::new();
    let _core = session.start_foreground();
    // Someone else's pipe, open as descriptor 9 in a `connect` that lives on.
    let mut handed = Command::new("/bin/sh");
    handed.args(["-c", "exec \"$0\" connect 9>&2 2>/dev/null", BIN]);
    for (name, value) in session.command().get_envs() {
        match value {
            Some(value) => handed.env(name, value),
            None => handed.env_remove(name),
        };
    }
    let mut child = handed
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut pipe = child.stderr.take().unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tell.send(pipe.read_to_end(&mut Vec::new()).is_ok());
    });
    let ended = told.recv_timeout(Duration::from_secs(10));

    // It still carries requests.
    writeln!(child.stdin.take().unwrap(), "core.status").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(json_lines(&out.stdout)[0]["result"]["session"], "test");
    assert_eq!(ended, Ok(true), "whoever reads the pipe waits on `connect`");
}
