//! A stop signal always ends the core, even while calls are held.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::common::{Session, signal};
use crate::mail_deadline::{call_as, terminal};

#[test]
fn a_stop_signal_ends_the_core_while_a_call_is_held() {
    let session = Session::new();
    let mut core = session.start_foreground();
    let (asker, _) = terminal(&session);
    let (_, address) = terminal(&session);
    let question = call_as(
        &session,
        &asker,
        "message.send",
        &json!({ "to": [address], "body": "Which cache?", "kind": "question",
                 "blocking": true, "choices": ["redis", "none"] }),
    )["message"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // A wait the core holds for up to fifty seconds.
    let params = json!({ "message": question, "timeoutMs": 50_000 }).to_string();
    let held = {
        let cmd = session
            .command()
            .env("DISPATCH_SESSION_TOKEN", &asker)
            .args(["call", "message.wait", &params])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        cmd.unwrap()
    };
    std::thread::sleep(Duration::from_secs(1));

    let signalled = Instant::now();
    signal(core.0.id(), "TERM");
    let deadline = signalled + Duration::from_secs(10);
    while core.0.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the core was still running 10s after SIGTERM: {}",
            session.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !session.socket().exists(),
        "a stopped core leaves no socket"
    );
    let mut held = held;
    let _ = held.kill();
    let _ = held.wait();
}

/// A test core ends once the process that started it is gone, so a test
/// run killed before its sessions drop leaves no core behind.
#[test]
fn a_core_ends_when_the_process_it_serves_is_gone() {
    let session = Session::new();
    let mut owner = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let owner_pid = owner.id().to_string();
    let mut core = session.start_foreground_with(&[("DISPATCH_EXIT_WITH_PID", &owner_pid)]);
    crate::common::wait_for(|| session.socket().exists());
    owner.kill().unwrap();
    owner.wait().unwrap();
    crate::common::wait_for(|| matches!(core.0.try_wait(), Ok(Some(_))));
}
