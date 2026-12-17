//! A core that restarts with runs live: each goes on where it was. One
//! whose host died with the core resumes its agent's own session in the
//! same worktree, told only that Dispatch restarted, and the agent the old
//! host started is never left running beside it; one that was checking
//! runs its checks again; one waiting on a person still waits on the same
//! gate; one whose host lived on is followed again, its gate intact.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Repo, git};
use crate::common::{alive, kill};

const RESTARTED: &str = "Dispatch restarted; continue where you were.";

fn bypass() -> Value {
    json!({ "mode": "bypassPermissions" })
}

/// Kill the core and every holder and host its terminals left, at once,
/// as a machine that restarts does: nothing is told, nothing is recorded.
fn die(repo: &Repo) {
    let pid: u32 = std::fs::read_to_string(repo.session.dir().join("core.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    kill(pid);
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < deadline, "the core did not die");
        std::thread::sleep(Duration::from_millis(20));
    }
    for p in repo.session.terminal_pids() {
        kill(p);
    }
    let _ = std::fs::remove_file(repo.session.socket());
}

/// The agent's process as the run's host reported it.
fn agent_pid(repo: &Repo, run: &str) -> Option<u32> {
    let db = rusqlite::Connection::open(repo.session.dir().join("machine.db")).unwrap();
    db.query_row(
        "SELECT json_extract(spec, '$.agentPid') FROM runs WHERE id = ?1",
        [run],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn a_run_whose_host_died_with_the_core_resumes_its_own_session() {
    let repo = Repo::new("");
    let task = repo.task("Add two files", &["src/**"]);
    let script = json!({
        "work": [
            { "write": "src/a.txt", "content": "a\n" },
            { "commit": "Add a.txt" },
            { "say": "halfway there" },
            { "sleepMs": 120_000 },
        ],
        "when": [{ "contains": RESTARTED, "steps": [
            { "write": "src/b.txt", "content": "b\n" },
            { "commit": "Add b.txt" },
        ] }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    let working = repo.wait_run(&id, |r| {
        r["state"] == "working" && r["agentSession"].is_string()
    });
    let session = working["agentSession"].clone();
    let deadline = Instant::now() + Duration::from_mins(1);
    while !repo.log_text(&id).contains("halfway there") {
        assert!(Instant::now() < deadline, "{}", repo.log_text(&id));
        std::thread::sleep(Duration::from_millis(100));
    }
    let old = agent_pid(&repo, &id).expect("the host reported its agent's pid");

    die(&repo);

    // The next core (started by this call) resumes it.
    let done = repo.wait_state(&id, "ready");
    assert_eq!(done["agentSession"], session, "its own session, resumed");
    assert_eq!(done["round"], 0, "a restart is not a fix round");
    let branch = done["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["log", "-2", "--format=%s", branch]),
        "Add b.txt\nAdd a.txt",
        "the same worktree, its first commit kept"
    );
    let log = repo.log_text(&id);
    assert!(
        log.contains("Dispatch restarted: resuming its agent's session"),
        "{log}"
    );
    assert!(!log.contains("[error]"), "it never failed: {log}");
    assert!(
        !alive(old),
        "the agent the old host started does not run beside the resumed one"
    );
}

#[test]
fn a_run_that_was_checking_runs_its_checks_again() {
    let go = tempfile::tempdir().unwrap();
    let flag = go.path().join("go");
    let config =
        "verifySteps:\n  - name: slow\n    command: test -f \"$RESTART_GO\" || sleep 120\n";
    let repo = Repo::with_env(config, &[("RESTART_GO", flag.to_str().unwrap())]);
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    repo.wait_run(&id, |r| r["state"] == "checking" && r["reason"].is_null());
    std::thread::sleep(Duration::from_secs(1));

    die(&repo);
    std::fs::write(&flag, "").unwrap();

    let done = repo.wait_state(&id, "ready");
    assert_eq!(done["checks"][0]["ok"], true, "{done:#}");
    let log = repo.log_text(&id);
    assert!(
        log.contains("Dispatch restarted: running its checks again"),
        "{log}"
    );
    assert!(log.contains("passed slow"), "{log}");
}

#[test]
fn a_run_waiting_on_a_person_still_waits_on_the_same_gate() {
    let repo = Repo::new("");
    let task = repo.task("Fix the flaky test", &["src/**"]);
    let script = json!({
        "work": [{ "mcp": "gate_ask", "arguments": { "type": "wake",
            "body": "It does not reproduce. Wake t-2 to look?",
            "data": { "target": "t-2", "message": "look" } } }],
        "when": [{ "contains": "It is fixed upstream", "steps": [
            { "write": "src/fix.txt", "content": "fixed\n" },
            { "commit": "Fix it" },
        ] }],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    let gate = repo.wait_state(&id, "waiting")["asked"][0]
        .as_str()
        .unwrap()
        .to_owned();

    die(&repo);

    let after = repo.run(&id);
    assert_eq!(after["state"], "waiting", "{after:#}");
    assert_eq!(after["asked"][0], gate.as_str(), "{after:#}");
    let open = repo.call("gate.get", &json!({ "gate": gate }));
    assert!(open["answer"].is_null(), "the gate is intact: {open:#}");
    repo.call(
        "gate.answer",
        &json!({ "gate": gate, "choice": "deny", "body": "It is fixed upstream." }),
    );
    repo.wait_state(&id, "ready");
}

#[test]
fn a_run_on_a_tool_gate_whose_host_lived_on_goes_on_after_a_restart() {
    let repo = Repo::new("");
    let task = repo.task("Run a command", &["made.txt"]);
    let script = json!({
        "work": [
            { "tool": "Bash", "input": { "command": "echo made > made.txt" }, "ask": true },
            { "commit": "Make it" },
        ],
        "security": [{ "findings": [] }],
    });
    let id = repo.start(&task, "claude", &script, &json!({}));
    let gate = repo.wait_gate(&id);
    let session = repo.run(&id)["session"].clone();

    repo.session.run_json(&["core", "restart"]);

    let after = repo.run(&id);
    assert_eq!(after["state"], "working", "{after:#}");
    assert_eq!(after["session"], session, "the same host, followed again");
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    let done = repo.wait_state(&id, "ready");
    assert!(
        !repo.log_text(&id).contains("Dispatch restarted"),
        "{done:#}"
    );
}
