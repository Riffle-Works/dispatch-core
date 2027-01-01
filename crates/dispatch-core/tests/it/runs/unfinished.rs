//! A run is never ready while its agent is not done: a turn that ends with
//! a job still queued or running waits for it, one that says it is not done
//! is resumed to finish, and one that says nothing is asked once. Until
//! then nothing opens or merges.

use std::fs::File;

use serde_json::{Value, json};

use super::{Repo, git};
use crate::common::{BIN, kill, wait_for};

const GITHUB: &str = "landing:\n  pollSeconds: 1\n";
const LOCAL: &str = "landing:\n  local: true\n";

fn bypass() -> Value {
    json!({ "mode": "bypassPermissions" })
}

/// Another build holds the machine's only check slot.
pub(super) fn hold_slot(repo: &Repo) -> File {
    let dir = repo.session.home.path().join("check-slots");
    std::fs::create_dir_all(&dir).unwrap();
    let held = File::create(dir.join("0.lock")).unwrap();
    held.try_lock().unwrap();
    held
}

/// A step that leaves `slot run -- sh -c <command>` in the background, its
/// pid in `pid`.
fn queue(command: &str, pid: &std::path::Path) -> Value {
    json!({ "tool": "Bash", "input": { "command": format!(
        "nohup '{BIN}' slot run -- sh -c '{command}' > /dev/null 2>&1 & echo $! > '{}'; sleep 1",
        pid.display()
    ) } })
}

pub(super) fn status(done: bool, left: &str) -> Value {
    let mut arguments = json!({ "done": done });
    if !left.is_empty() {
        arguments["left"] = json!(left);
    }
    json!({ "mcp": "record_done", "arguments": arguments })
}

/// Work that commits `src/a.txt`, leaves a slot job queued and says nothing.
pub(super) fn leaves_a_job(command: &str, pid: &std::path::Path, then: &Value) -> Value {
    json!({
        "echoPrompt": true,
        "work": [
            { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" },
            queue(command, pid), { "silent": true },
        ],
        "when": [{ "contains": "# What you were waiting on", "steps": then }],
    })
}

pub(super) fn waits_on_job(r: &Value) -> bool {
    r["completion"]["waiting"][0]["state"] == "queued" && r["phase"].is_null()
}

#[test]
fn a_turn_that_ends_with_a_queued_job_waits_then_resumes_the_same_session() {
    let repo = Repo::new(LOCAL);
    let held = hold_slot(&repo);
    let pid = repo.session.home.path().join("job.pid");
    let task = repo.task("Add a", &["src/**"]);
    let script = leaves_a_job(
        "exit 3",
        &pid,
        &json!([{ "write": "src/b.txt", "content": "b\n" }, { "commit": "Add b" }]),
    );
    let id = repo.start(&task, "claude", &script, &bypass());
    let waiting = repo.wait_run(&id, waits_on_job);
    assert_eq!(waiting["state"], "working", "{waiting:#}");
    let reason = waiting["reason"].as_str().unwrap();
    assert!(
        reason.contains("waiting on its job `sh -c") && reason.contains("queued"),
        "{reason}"
    );
    let refused = repo.refused("run.merge", &json!({ "run": id }));
    assert!(refused.contains("waiting on its job"), "{refused}");
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(waits_on_job(&repo.run(&id)), "still waiting while queued");
    assert!(!repo.log_text(&id).contains("[review]"));

    drop(held);
    let ready = repo.wait_state(&id, "ready");
    assert_eq!(ready["agentSession"], waiting["agentSession"]);
    assert_eq!(ready["round"], 0, "waiting is not a fix round");
    assert_eq!(ready["completion"]["stated"]["done"], true, "{ready:#}");
    let log = repo.log_text(&id);
    assert!(log.contains("ended with exit code 3"), "{log}");
    let branch = ready["worktree"]["branch"].as_str().unwrap();
    assert_eq!(
        git(&repo.dir, &["log", "-2", "--format=%s", branch]),
        "Add b\nAdd a"
    );
    repo.call("run.merge", &json!({ "run": id }));
    repo.wait_state(&id, "landed");
}

#[test]
fn a_job_that_dies_resumes_the_agent_instead_of_hanging_the_run() {
    let repo = Repo::new("");
    let held = hold_slot(&repo);
    let pid = repo.session.home.path().join("job.pid");
    let task = repo.task("Add a", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &leaves_a_job("true", &pid, &json!([])),
        &bypass(),
    );
    repo.wait_run(&id, waits_on_job);
    kill(
        std::fs::read_to_string(&pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
    );
    wait_for(|| {
        repo.log_text(&id)
            .contains("ended without saying how it went")
    });
    drop(held);
    repo.wait_state(&id, "ready");
}

#[test]
fn a_job_that_never_reports_is_waited_on_only_so_long() {
    let repo = Repo::with_env("", &[("DISPATCH_JOB_WAIT_MS", "3000")]);
    let held = hold_slot(&repo);
    let pid = repo.session.home.path().join("job.pid");
    let task = repo.task("Add a", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &leaves_a_job("true", &pid, &json!([])),
        &bypass(),
    );
    // Told once, and not waited on again though it is still queued.
    wait_for(|| repo.log_text(&id).contains("is still queued after"));
    repo.wait_run(&id, |r| r["state"] == "checking");
    drop(held);
    repo.wait_state(&id, "ready");
}

#[test]
fn a_core_that_restarts_still_waits_on_the_job() {
    let repo = Repo::new("");
    let held = hold_slot(&repo);
    let pid = repo.session.home.path().join("job.pid");
    let task = repo.task("Add a", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &leaves_a_job("true", &pid, &json!([])),
        &bypass(),
    );
    let before = repo.wait_run(&id, waits_on_job);

    super::restart::die(&repo);

    let after = repo.run(&id);
    assert_eq!(after["state"], "working", "{after:#}");
    assert!(waits_on_job(&after), "{after:#}");
    drop(held);
    let ready = repo.wait_state(&id, "ready");
    assert_eq!(ready["agentSession"], before["agentSession"]);
    assert!(repo.log_text(&id).contains("ended with exit code 0"));
}

#[test]
fn a_command_left_in_the_background_is_waited_on_too() {
    let repo = Repo::new("");
    let go = repo.session.home.path().join("go");
    let task = repo.task("Add a", &["src/**"]);
    let left = format!(
        "nohup sh -c 'while [ ! -e \"{}\" ]; do sleep 0.2; done' > /dev/null 2>&1 &",
        go.display()
    );
    let script = json!({
        "work": [
            { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" },
            { "tool": "Bash", "input": { "command": left } },
            status(false, "the tests still run"),
        ],
        "when": [{ "contains": "# What you were waiting on", "steps": [] }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    let waiting = repo.wait_run(&id, |r| r["completion"]["waiting"][0].is_object());
    assert_eq!(waiting["completion"]["waiting"][0]["kind"], "background");
    assert_eq!(waiting["state"], "working", "{waiting:#}");
    std::fs::write(&go, "").unwrap();
    repo.wait_state(&id, "ready");
}

#[test]
fn an_agent_that_says_it_is_not_done_never_becomes_ready() {
    let repo = Repo::new(LOCAL);
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" },
                 status(false, "nothing has been tested")],
        "when": [
            { "contains": "You are sent back", "steps": [status(true, "")] },
            { "contains": "You said you are not done", "steps":
                [status(false, "nothing has been tested")] },
        ],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    let mut seen = Vec::new();
    let held = repo.wait_run(&id, |r| {
        seen.push(r["state"].as_str().unwrap().to_owned());
        r["state"] == "checks-failed"
    });
    assert!(
        !seen.iter().any(|s| s == "ready" || s == "checking"),
        "{seen:?}"
    );
    assert_eq!(held["completion"]["hold"]["kind"], "unfinished", "{held:#}");
    assert!(held["reason"].as_str().unwrap().contains("unfinished"));
    let log = repo.log_text(&id);
    assert_eq!(log.matches("resuming it to finish").count(), 3, "{log}");
    assert!(!log.contains("[security]"), "no later step ran: {log}");

    let refused = repo.refused("run.merge", &json!({ "run": id }));
    assert!(refused.contains("unfinished"), "{refused}");
    let items = repo.call("overseer.attention", &json!({}))["items"].clone();
    let item = items
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["run"] == id.as_str())
        .unwrap_or_else(|| panic!("{items:#}"));
    assert_eq!(item["kind"], "unfinished", "{item:#}");
    assert_eq!(item["choices"], json!(["send-back", "dismiss"]));
    assert!(
        item["outcome"]["text"]
            .as_str()
            .unwrap()
            .contains("nothing has been tested"),
        "{item:#}"
    );
    assert!(
        !item["todo"].as_str().unwrap().contains("tested"),
        "the agent's words stay out of the report line"
    );

    repo.call("run.sendBack", &json!({ "run": id, "why": "test it" }));
    repo.wait_state(&id, "ready");
}

#[test]
fn an_agent_that_says_nothing_is_asked_once_then_shown_unconfirmed() {
    let repo = Repo::new("");
    let task = repo.task("Add a", &["src/**"]);
    let mut script = json!({
        "silent": true,
        "echoPrompt": true,
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "when": [{ "contains": "did not say whether", "steps": [] }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    let held = repo.wait_state(&id, "checks-failed");
    assert_eq!(
        held["completion"]["hold"]["kind"], "unconfirmed",
        "{held:#}"
    );
    let log = repo.log_text(&id);
    assert_eq!(log.matches("prompt: # Are you done?").count(), 1, "{log}");

    // One that answers when asked goes on.
    let task = repo.task("Add a again", &["src/**"]);
    script["when"][0]["steps"] = json!([status(true, "")]);
    let id = repo.start(&task, "claude", &script, &bypass());
    repo.wait_state(&id, "ready");
}

#[test]
fn codex_and_one_shot_agents_are_held_to_it_too() {
    let repo = Repo::new("");
    for agent in ["codex", "gemini"] {
        let task = repo.task(agent, &["src/**"]);
        let script = json!({
            "silent": true,
            "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        });
        let id = repo.start(
            &task,
            agent,
            &script,
            &json!({ "mode": "bypassPermissions" }),
        );
        let held = repo.wait_state(&id, "checks-failed");
        assert_eq!(held["completion"]["hold"]["kind"], "unconfirmed", "{agent}");
    }
}

#[test]
fn a_send_back_clears_the_statement_and_its_open_pull_request_is_not_merged() {
    let repo = Repo::with_github(GITHUB);
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
        "fix": [{ "sleepMs": 4000 },
                { "write": "src/b.txt", "content": "b\n" }, { "commit": "Add b" }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    let open = repo.wait_state(&id, "pr-open");
    assert_eq!(open["completion"]["stated"]["done"], true);
    let back = repo.call("run.sendBack", &json!({ "run": id, "why": "add b" }));
    assert!(back["completion"]["stated"].is_null(), "{back:#}");
    let refused = repo.refused("run.merge", &json!({ "run": id }));
    assert!(refused.contains("has not said it is done"), "{refused}");
    assert_eq!(repo.gh().pull(1).unwrap().state, "open");
    repo.wait_run(&id, |r| {
        r["state"] == "pr-open" && r["pr"]["pushed"] != open["pr"]["pushed"]
    });
    repo.call("run.merge", &json!({ "run": id }));
    repo.wait_state(&id, "landed");
}

#[test]
fn a_run_stored_as_not_done_opens_nothing_even_once_its_checks_pass() {
    let scratch = tempfile::tempdir().unwrap();
    let (go, started) = (scratch.path().join("go"), scratch.path().join("started"));
    let check = format!(
        "test -f '{}' || {{ touch '{}'; sleep 120; }}",
        go.display(),
        started.display()
    );
    let repo = Repo::with_github(&format!(
        "{GITHUB}verifySteps:\n  - name: wait\n    command: \"{check}\"\n"
    ));
    let task = repo.task("Add a", &["src/**"]);
    let script = json!({
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }],
    });
    let id = repo.start(&task, "claude", &script, &bypass());
    wait_for(|| started.exists());

    // The last gate goes by the record, however the run came past the first.
    super::restart::die(&repo);
    let db = rusqlite::Connection::open(repo.session.dir().join("machine.db")).unwrap();
    let changed = db
        .execute(
            "UPDATE runs SET data = json_set(data, '$.completion.stated.done', json('false')) \
             WHERE id = ?1",
            [&id],
        )
        .unwrap();
    assert_eq!(changed, 1);
    drop(db);
    std::fs::write(&go, "").unwrap();

    let held = repo.wait_state(&id, "checks-failed");
    assert_eq!(held["checks"][0]["ok"], true, "{held:#}");
    assert_eq!(held["completion"]["hold"]["kind"], "unfinished", "{held:#}");
    assert!(held["pr"].is_null(), "nothing opened: {held:#}");
    assert!(repo.log_text(&id).contains("nothing opened or merged"));
}
