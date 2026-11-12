//! Step 8: any command starts the core; one core per session; status, stop,
//! restart and logs.

use std::thread;

use crate::common::Session;

#[test]
fn twenty_commands_at_once_start_exactly_one_core() {
    let session = Session::new();
    let pids: Vec<i64> = thread::scope(|scope| {
        let handles: Vec<_> = (0..20)
            .map(|_| {
                scope.spawn(|| {
                    session.run_json(&["call", "core.status"])["pid"]
                        .as_i64()
                        .unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(
        pids.windows(2).all(|w| w[0] == w[1]),
        "every command reached one core: {pids:?}"
    );
    let listening = session.log().matches("core listening").count();
    assert_eq!(listening, 1, "exactly one core served:\n{}", session.log());
}

#[test]
fn status_does_not_start_a_core() {
    let session = Session::new();
    let out = session.run(&["core", "status"]);
    assert_eq!(out.status.code(), Some(69));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no core runs for session `test`"));
    assert!(!session.socket().exists());
}

#[test]
fn stop_then_any_command_starts_a_fresh_core() {
    let session = Session::new();
    let first = session.run_json(&["call", "core.status"])["pid"]
        .as_i64()
        .unwrap();
    assert_eq!(session.run_json(&["core", "stop"])["stopped"], true);
    assert!(!session.socket().exists(), "the socket went with the core");
    assert_eq!(session.run(&["core", "status"]).status.code(), Some(69));
    assert_eq!(
        session.run_json(&["core", "stop"])["stopped"],
        false,
        "stopping twice is fine"
    );

    let second = session.run_json(&["call", "core.status"])["pid"]
        .as_i64()
        .unwrap();
    assert_ne!(first, second);
}

#[test]
fn restart_replaces_the_core() {
    let session = Session::new();
    let first = session.run_json(&["call", "core.status"])["pid"]
        .as_i64()
        .unwrap();
    let after = session.run_json(&["core", "restart"]);
    assert_ne!(after["pid"].as_i64().unwrap(), first);
    assert_eq!(session.run_json(&["core", "status"])["pid"], after["pid"]);
}

#[test]
fn a_stale_socket_from_a_dead_core_is_replaced() {
    let session = Session::new();
    let fg = session.start_foreground();
    drop(fg); // SIGKILL: no chance to clean up.
    assert!(session.socket().exists(), "the dead core left its socket");
    let status = session.run_json(&["call", "core.status"]);
    assert_eq!(status["session"], "test");
}

#[test]
fn sessions_in_one_home_are_separate_cores() {
    let session = Session::new();
    let other = |args: &[&str]| {
        let out = session
            .command()
            .env("DISPATCH_SESSION", "other")
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let status_other = other(&["call", "core.status"]);
    let status_test = session.run_json(&["call", "core.status"]);
    assert_eq!(status_test["session"], "test");
    assert_eq!(status_other["session"], "other");
    assert_ne!(status_test["pid"], status_other["pid"]);
    assert_eq!(other(&["core", "stop", "--json"])["stopped"], true);
}

#[test]
fn logs_show_the_core_starting() {
    let session = Session::new();
    session.run_json(&["call", "core.status"]);
    let out = session.run(&["core", "logs", "--lines", "5"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("core listening"));
}
