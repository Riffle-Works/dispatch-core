//! Step 8: any command starts the core; one core per session; status, stop,
//! restart and logs.

use std::thread;
use std::time::Duration;

use crate::common::{Session, within};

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
fn a_command_that_starts_the_core_lets_its_caller_read_to_the_end() {
    // The core outlives the command that started it, so it must not hold
    // the command's output open: a caller reading it would wait for the
    // core to stop.
    within(Duration::from_mins(1), |stage| {
        let session = Session::new();
        stage.at("reading what the command printed");
        let out = session.run(&["call", "core.status"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        stage.at("stopping the core");
    });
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

/// A socket that takes connections and never answers, as a hung core does.
fn silent_core(session: &Session) {
    std::fs::create_dir_all(session.dir()).unwrap();
    let listener = terminals::platform::listen(&session.socket()).unwrap();
    thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
        }
    });
}

#[test]
fn a_core_that_does_not_answer_fails_a_command_in_bounded_time() {
    let mut session = Session::new();
    session
        .env
        .push(("DISPATCH_CALL_TIMEOUT".into(), "1".into()));
    silent_core(&session);
    for args in [
        &["call", "core.status"][..],
        &["core", "status"],
        &["project", "list"],
    ] {
        let began = std::time::Instant::now();
        let out = session.run(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            began.elapsed() < std::time::Duration::from_secs(10),
            "{args:?} took {:?}",
            began.elapsed()
        );
        assert_eq!(out.status.code(), Some(69), "{args:?}: {stderr}");
        assert!(stderr.contains("is not responding"), "{args:?}: {stderr}");
        assert!(stderr.contains("core restart"), "{args:?}: {stderr}");
    }
}

/// A core that answers `core.status` at once and anything else after `slow`.
fn slow_core(session: &Session, slow: std::time::Duration) {
    use std::io::{BufRead, BufReader, Write};
    std::fs::create_dir_all(session.dir()).unwrap();
    let listener = terminals::platform::listen(&session.socket()).unwrap();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            thread::spawn(move || {
                let mut writer = stream.try_clone().unwrap();
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { return };
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    if request["method"] != "core.status" {
                        thread::sleep(slow);
                    }
                    let answer = serde_json::json!({
                        "jsonrpc": "2.0", "id": request["id"], "result": { "slow": true }
                    });
                    if writeln!(writer, "{answer}").is_err() {
                        return;
                    }
                }
            });
        }
    });
}

#[test]
fn a_slow_call_to_a_core_that_answers_keeps_waiting() {
    let mut session = Session::new();
    session
        .env
        .push(("DISPATCH_CALL_TIMEOUT".into(), "1".into()));
    slow_core(&session, std::time::Duration::from_secs(3));
    let out = session.run(&["call", "task.slow"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("slow"));
}
