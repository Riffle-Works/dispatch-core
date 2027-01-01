//! A core that died with an Overseer turn and a run on gates, their hosts
//! gone with it: the next core withdraws their gates, saying why, and both
//! go on where they were: the run's agent session and the conversation
//! resume, told that Dispatch restarted, instead of failing or waiting
//! forever.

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
    kill_core(repo);
    for p in repo.session.terminal_pids() {
        kill(p);
    }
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

/// Kill the core alone: what its terminals hold lives on.
fn kill_core(repo: &Repo) {
    let pid: u32 = std::fs::read_to_string(repo.session.dir().join("core.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    kill(pid);
    let deadline = Instant::now() + Duration::from_mins(1);
    while alive(pid) {
        assert!(Instant::now() < deadline, "the core did not die");
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = std::fs::remove_file(repo.session.socket());
}

/// An older core asked the person about a tool this one knows only reads.
/// Its request leaves Needs you, and the turn held on it goes on.
#[test]
fn a_read_an_older_core_asked_about_leaves_needs_you() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "session_label", "arguments": { "label": "planning" }, "ask": true },
            { "say": "after" },
        ] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "look" }),
    );
    let gate = wait_gate(&repo, "mcp__dispatch__session_label");
    kill_core(&repo);
    let db = rusqlite::Connection::open(repo.session.dir().join("machine.db")).unwrap();
    let changed = db
        .execute(
            "UPDATE messages SET data = replace(data, 'session_label', 'chat_read') WHERE id = ?1",
            [&gate],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(db);

    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "{attention:#}");
    let got = repo.call("gate.get", &json!({ "gate": gate }));
    assert_eq!(got["answer"]["choice"], "approve", "{got:#}");
    assert!(got["answer"]["data"]["withdrawn"].is_string(), "{got:#}");
    let log = super::talk::text(&super::talk::wait_quiet(&repo, &id));
    assert!(log.contains("[assistant] after"), "{log}");
}

/// A write an older core asked about still waits on its person.
#[test]
fn a_write_asked_about_still_waits_after_a_restart() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "work": [
            { "mcp": "session_label", "arguments": { "label": "planning" }, "ask": true },
        ] }),
    );
    repo.call(
        "overseer.say",
        &json!({ "conversation": id, "text": "look" }),
    );
    let gate = wait_gate(&repo, "mcp__dispatch__session_label");
    kill_core(&repo);
    let got = repo.call("gate.get", &json!({ "gate": gate }));
    assert!(got["answer"].is_null(), "{got:#}");
}

#[test]
fn a_restarted_core_resumes_turns_and_runs_whose_host_is_gone() {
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
    let session = repo.run(&run)["agentSession"].clone();
    let run_terminal = repo.run(&run)["session"].as_str().unwrap().to_owned();

    die_hard(&repo, &id, &[&turn_terminal, &run_terminal]);

    // The next core (started by this call) withdraws the gates of the
    // hosts gone; the resumed agents ask again.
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
    let again = wait_gate(&repo, "mcp__dispatch__session_label");
    assert_ne!(again, turn_gate, "the resumed turn asks again");
    let after = repo.call("overseer.conversation", &json!({ "conversation": id }));
    assert!(
        super::talk::text(&after).contains("[notice] Dispatch restarted; continue where you were."),
        "{}",
        super::talk::text(&after)
    );
    assert_ne!(after["conversation"]["session"], turn_terminal.as_str());

    let resumed = repo.wait_run(&run, |r| {
        r["session"].is_string() && r["session"] != run_terminal.as_str()
    });
    assert_ne!(resumed["state"], "failed", "{resumed:#}");
    assert_eq!(resumed["agentSession"], session, "its own session");
    let again = repo.wait_gate(&run);
    assert_ne!(again, run_gate, "the resumed agent asks again");
    assert!(
        repo.log_text(&run)
            .contains("Dispatch restarted: resuming its agent's session"),
        "{}",
        repo.log_text(&run)
    );
}
