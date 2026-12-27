//! Terminals: programs held by holders that outlive the core.

use serde_json::Value;

use crate::common::{Session, alive, kill, wait_for};

fn terminal(session: &Session, id: &str) -> Value {
    session.run_json(&["terminal", "list"])["terminals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .cloned()
        .unwrap_or_else(|| panic!("no terminal {id}"))
}

#[test]
fn killing_the_core_leaves_the_program_running_and_a_new_core_finds_it() {
    let session = Session::new();
    let core = session.start_foreground();
    let started = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let id = started["id"].as_str().unwrap().to_owned();
    let pid = u32::try_from(started["pid"].as_u64().unwrap()).unwrap();
    assert_eq!(started["state"], "live");

    drop(core); // SIGKILL: the core gets no chance to clean up.
    assert!(alive(pid), "the program outlived the core");

    let _core = session.start_foreground();
    let found = terminal(&session, &id);
    assert_eq!(found["state"], "live", "the new core reached its holder");
    assert_eq!(found["pid"], pid);

    // The new core follows the holder: an exit reaches it.
    kill(pid);
    wait_for(|| terminal(&session, &id)["state"] == "ended");
    assert_eq!(terminal(&session, &id)["reason"], "exited");
}

#[test]
fn a_background_program_is_listed_with_its_folder_and_what_runs_in_it() {
    let session = Session::new();
    let _core = session.start_foreground();
    let folder = tempfile::Builder::new().prefix("work-").tempdir().unwrap();
    let cwd = folder.path().to_str().unwrap();
    let started = session.run_json(&[
        "terminal",
        "run",
        "exec sleep 1000",
        "--cwd",
        cwd,
        "--name",
        "worker",
    ]);
    let id = started["id"].as_str().unwrap();

    let listed = terminal(&session, id);
    assert_eq!(listed["state"], "live");
    assert_eq!(listed["cwd"], cwd);
    assert_eq!(listed["name"], "worker");
    assert_eq!(
        listed["argv"],
        serde_json::json!(["/bin/sh", "-c", "exec sleep 1000"])
    );
    let text = session.run(&["terminal", "list"]);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains(cwd) && text.contains("exec sleep 1000") && text.contains("(worker)"),
        "{text}"
    );

    let killed = session.run_json(&["terminal", "kill", "worker"]);
    assert_eq!(killed["state"], "ended");
    assert_eq!(killed["reason"], "killed");
}

#[test]
fn run_can_wait_for_the_end_or_answer_at_once() {
    let session = Session::new();
    let _core = session.start_foreground();
    let done = session.run_json(&["terminal", "run", "--wait", "exit 3"]);
    assert_eq!(done["state"], "ended");
    assert_eq!(done["reason"], "exited");
    assert_eq!(done["exitCode"], 3);

    let still = session.run_json(&[
        "terminal",
        "run",
        "--wait",
        "--timeout-ms",
        "200",
        "exec sleep 1000",
    ]);
    assert_eq!(still["state"], "live", "the timeout answered first");
    let id = still["id"].as_str().unwrap();
    session.run_json(&["terminal", "kill", id]);
}

#[test]
fn a_kept_terminal_gets_a_shell_when_its_program_is_lost() {
    let session = Session::new();
    let _core = session.start_foreground();
    let started = session.run_json(&["terminal", "run", "--keep", "exec sleep 1000"]);
    let id = started["id"].as_str().unwrap().to_owned();
    let old_pid = started["pid"].clone();
    for pid in session.terminal_pids() {
        kill(pid); // the holder and its program: lost, not exited
    }
    wait_for(|| {
        let t = terminal(&session, &id);
        t["state"] == "live" && t["pid"] != old_pid
    });
    assert_eq!(
        terminal(&session, &id)["argv"],
        serde_json::json!(["/bin/sh"])
    );
    session.run_json(&["terminal", "kill", &id]);
}

#[test]
fn only_finished_terminals_can_be_removed() {
    let session = Session::new();
    let _core = session.start_foreground();
    let started = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let id = started["id"].as_str().unwrap();
    let refused = session.run(&["terminal", "remove", id]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("still running"));

    session.run_json(&["terminal", "kill", id]);
    session.run_json(&["terminal", "remove", id]);
    assert_eq!(
        session.run_json(&["terminal", "list"])["terminals"],
        serde_json::json!([])
    );
    assert!(!session.dir().join("terminals").join(id).exists());
}

/// The screen's text, joined.
fn screen_text(session: &Session, id: &str) -> String {
    let read = session.run_json(&["terminal", "read", id, "--history", "100"]);
    let mut lines: Vec<String> = Vec::new();
    for key in ["history", "screen"] {
        for line in read[key].as_array().unwrap() {
            lines.push(line.as_str().unwrap().to_owned());
        }
    }
    lines.join("\n")
}

#[test]
fn text_sent_to_a_shell_appears_in_what_is_read_back() {
    let session = Session::new();
    let core = session.start_foreground();
    let shell = session.run_json(&["call", "terminal.run", r#"{"argv":["/bin/sh"]}"#]);
    let id = shell["id"].as_str().unwrap().to_owned();
    session.run_json(&["terminal", "send", &id, "echo hello-$((40 + 2))", "--enter"]);
    wait_for(|| screen_text(&session, &id).contains("\nhello-42"));

    // A new core rebuilds the screen from what the holder kept.
    drop(core);
    let _core = session.start_foreground();
    assert!(screen_text(&session, &id).contains("hello-42"));

    // A finished terminal can still be read.
    session.run_json(&["terminal", "send", &id, "exit", "--enter"]);
    wait_for(|| terminal(&session, &id)["state"] == "ended");
    assert!(screen_text(&session, &id).contains("hello-42"));
    let plain = session.run(&["terminal", "read", &id]);
    assert!(String::from_utf8_lossy(&plain.stdout).contains("hello-42"));
}

#[test]
fn a_program_that_prints_blocked_shows_as_blocked_and_one_that_prints_nothing_has_no_status() {
    let session = Session::new();
    let _core = session.start_foreground();
    // "Apply?" in base64, as the protocol carries messages.
    let blocked = session.run_json(&[
        "terminal",
        "run",
        r"printf '\033]7501;state=blocked:kind=permission:msg=QXBwbHk/\033\\'; exec sleep 1000",
    ]);
    let quiet = session.run_json(&["terminal", "run", "exec sleep 1000"]);
    let blocked_id = blocked["id"].as_str().unwrap().to_owned();
    wait_for(|| !terminal(&session, &blocked_id)["status"].is_null());
    let status = &terminal(&session, &blocked_id)["status"];
    assert_eq!(status["state"], "blocked");
    assert_eq!(status["kind"], "permission");
    assert_eq!(status["message"], "Apply?");
    assert!(terminal(&session, quiet["id"].as_str().unwrap())["status"].is_null());

    // What was reported is kept across a core restart.
    session.run_json(&["core", "restart"]);
    assert_eq!(
        terminal(&session, &blocked_id)["status"]["state"],
        "blocked"
    );
}

#[test]
fn a_program_is_not_said_to_have_ended_before_its_output_is_saved() {
    let session = Session::new();
    let _core = session.start_foreground();
    let started = session.run_json(&["terminal", "run", "read go; echo the-last-words"]);
    let id = started["id"].as_str().unwrap();
    // Saving to a pipe waits until someone reads it: a slow disk, held still.
    let output = session.dir().join("terminals").join(id).join("output");
    let made = std::process::Command::new("mkfifo")
        .arg(&output)
        .status()
        .unwrap();
    assert!(made.success());
    session.run_json(&["terminal", "send", id, "go", "--enter"]);
    let screen = || {
        let read = session.run_json(&["terminal", "read", id]);
        read["screen"].to_string() + &read["history"].to_string()
    };
    wait_for(|| screen().contains("the-last-words"));
    std::thread::sleep(std::time::Duration::from_secs(1));
    assert_eq!(terminal(&session, id)["state"], "live", "nothing is saved");

    let saved = std::fs::read(&output).unwrap();
    assert!(String::from_utf8_lossy(&saved).contains("the-last-words"));
    wait_for(|| terminal(&session, id)["state"] == "ended");
}
