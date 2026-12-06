//! A core that died with an Overseer turn and a run on gates, their hosts
//! gone with it: the next core ends the turn, fails the run and withdraws
//! their gates, each saying why, instead of leaving them waiting forever.

use std::time::{Duration, Instant};

use serde_json::json;

use super::end::wait_gate;
use super::talk::open;
use crate::common::{alive, kill};
use crate::runs::Repo;

/// Kill the core and every program its terminals hold, at once, and leave
/// the database as a core that died mid-write would: the turn's and the
/// run's terminals recorded as ended (no one heard it), and the turn's
/// session never recorded.
fn die_hard(repo: &Repo, conversation: &str, terminals: &[&str]) {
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
    let db = rusqlite::Connection::open(repo.session.dir().join("machine.db")).unwrap();
    for t in terminals {
        db.execute(
            "UPDATE terminals SET state = 'ended', reason = 'lost', ended_at_ms = 1 WHERE id = ?1",
            [t],
        )
        .unwrap();
    }
    db.execute(
        "UPDATE overseer_conversations SET data = json_set(data, '$.session', NULL) WHERE id = ?1",
        [conversation],
    )
    .unwrap();
}

#[test]
fn a_restarted_core_closes_turns_runs_and_gates_whose_host_is_gone() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "session_label", "arguments": { "label": "planning" }, "ask": true },
        ] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "label yourself" }),
    );
    let turn_gate = wait_gate(&repo, "mcp__dispatch__session_label");
    let turn = repo.call("overseer.conversation", &json!({ "conversation": id }));
    let turn_terminal = turn["conversation"]["session"].as_str().unwrap().to_owned();

    let task = repo.task("Run a command", &["made.txt"]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "echo made > made.txt" }, "ask": true },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    let run_gate = repo.wait_gate(&run);
    let run_terminal = repo.run(&run)["session"].as_str().unwrap().to_owned();

    die_hard(&repo, &id, &[&turn_terminal, &run_terminal]);

    // The next core (started by this call) closes all of it.
    let after = repo.call("overseer.conversation", &json!({ "conversation": id }));
    assert_eq!(after["conversation"]["state"], "idle", "{after:#}");
    assert!(
        super::talk::text(&after).contains("its host was gone when the core started"),
        "{}",
        super::talk::text(&after)
    );
    let failed = repo.run(&run);
    assert_eq!(failed["state"], "failed", "{failed:#}");
    assert_eq!(
        failed["reason"], "its run-host was gone when the core started",
        "{failed:#}"
    );
    for gate in [&turn_gate, &run_gate] {
        let got = repo.call("gate.get", &json!({ "gate": gate }));
        assert_eq!(got["answer"]["choice"], "deny", "{got:#}");
        assert!(
            got["answer"]["body"]
                .as_str()
                .unwrap()
                .starts_with("Withdrawn:"),
            "{got:#}"
        );
    }
}
