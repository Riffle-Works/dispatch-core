//! The Overseer as the way a person works: they talk to it, it creates and
//! dispatches tasks, and it flags them down when something needs them.
//! Every agent here, the Overseer's included, is the fake.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::talk::{open, say, text, wait_quiet};
use crate::runs::{FAKE, Repo};

/// A project whose `claude` is the fake.
fn repo() -> Repo {
    Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ))
}

/// The conversation's script file, rewritten mid-test (each turn reads it).
pub fn rescript(repo: &Repo, script: &Value) {
    let file = repo.session.home.path().join("overseer-script.json");
    std::fs::write(&file, script.to_string()).unwrap();
}

/// Wait (up to three minutes, for a loaded machine) for the action `ready`
/// picks; it returns as soon as the action is there.
pub fn wait_action(repo: &Repo, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_mins(3);
    loop {
        let actions = repo.call("overseer.actions", &json!({}))["actions"].clone();
        if let Some(a) = actions.as_array().unwrap().iter().find(|a| ready(a)) {
            return a.clone();
        }
        assert!(Instant::now() < deadline, "no such action: {actions}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Wait (up to three minutes, for a loaded machine) for a line in the
/// conversation; its text.
pub fn wait_line(repo: &Repo, id: &str, role: &str, has: &str) -> String {
    let deadline = Instant::now() + Duration::from_mins(3);
    loop {
        let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
        let found = t["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["role"] == role && l["text"].as_str().is_some_and(|x| x.contains(has)));
        if let Some(l) = found {
            return l["text"].as_str().unwrap().to_owned();
        }
        assert!(Instant::now() < deadline, "no such line: {}", text(&t));
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Wait (up to a minute) until the conversation has had `turns` turns and
/// none is running.
pub fn wait_turns(repo: &Repo, id: &str, turns: u64) -> Value {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
        let c = &t["conversation"];
        if c["turns"].as_u64() >= Some(turns) && c["state"] != "thinking" {
            return t;
        }
        assert!(Instant::now() < deadline, "timed out: {}", text(&t));
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Start a run that fails at once: something new for the person, which
/// wakes the Overseer.
pub fn fail_a_run(repo: &Repo, title: &str) -> String {
    let task = repo.task(title, &[]);
    let run = repo.start(
        &task,
        "claude",
        &json!({ "fail": "boom", "work": [] }),
        &json!({}),
    );
    repo.wait_state(&run, "failed");
    run
}

/// The key people read a task by, as reports name it.
pub fn key_of(repo: &Repo, task: &str) -> String {
    repo.call("task.get", &json!({ "project": "p", "id": task }))["key"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The key of a run's task, as reports name the run.
pub fn run_key(repo: &Repo, run: &str) -> String {
    let task = repo.run(run)["task"].as_str().unwrap().to_owned();
    key_of(repo, &task)
}

fn titled(repo: &Repo, title: &str) -> Option<Value> {
    repo.call("task.list", &json!({ "project": "p" }))["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["fields"]["title"] == title)
        .cloned()
}

fn items(repo: &Repo) -> Vec<Value> {
    repo.call("overseer.attention", &json!({}))["items"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn talking_to_the_overseer_creates_a_task_and_dispatches_it() {
    let repo = repo();
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "add offline mode", "steps": [
            { "mcp": "overseer_create_task", "arguments": {
                "project": "p", "title": "Add offline mode", "priority": "high",
                "writes": ["src/offline/**"], "dispatch": { "agent": "claude" } } },
        ] }], "work": [{ "say": "ok" }] }),
    );
    let log = text(&say(&repo, &id, "please add offline mode"));
    assert!(log.contains("overseer_create_task said:"), "{log}");
    assert!(
        log.contains(r#""done":true"#) && log.contains(r#""consent":"asked in line 1""#),
        "the person's own words are consent: {log}"
    );
    let task = titled(&repo, "Add offline mode").expect("the task was created");
    assert_ne!(task["fields"]["status"], "backlog", "ready to work: {task}");
    assert_eq!(task["fields"]["priority"], "high");
    let id_of_task = task["id"].as_str().unwrap();
    let runs = repo.call("run.list", &json!({ "all": true }))["runs"].clone();
    assert!(
        runs.as_array()
            .unwrap()
            .iter()
            .any(|r| r["task"] == id_of_task),
        "a run started on it: {runs}"
    );
    let action = wait_action(&repo, |a| a["kind"] == "create-task");
    assert_eq!(action["tasks"], json!([id_of_task]));
    assert_eq!(action["runs"].as_array().unwrap().len(), 1, "{action}");
    assert_eq!(action["gate"], Value::Null, "nobody was asked");
}

#[test]
fn what_the_overseer_starts_on_its_own_asks_first_unless_granted() {
    let repo = repo();
    // Adding a task is the Overseer's to decide by default; this person
    // wants it proposed.
    repo.call("policy.set", &json!({ "kind": "split", "mode": "propose" }));
    let id = open(
        &repo,
        &json!({ "when": [{ "contains": "Nobody has spoken", "steps": [
            { "mcp": "overseer_create_task", "arguments": {
                "project": "p", "title": "Look into the failure", "why": "a run failed" } },
        ] }], "work": [{ "say": "ok" }] }),
    );
    fail_a_run(&repo, "First");
    let asked = wait_action(&repo, |a| {
        a["kind"] == "create-task" && a["gate"].is_string()
    });
    assert_eq!(asked["state"], "queued", "{asked}");
    let gate = asked["gate"].as_str().unwrap().to_owned();
    assert!(titled(&repo, "Look into the failure").is_none(), "not made");
    let gates = repo.call("overseer.attention", &json!({}))["gates"].to_string();
    assert!(
        gates.contains(&gate) && gates.contains("create task"),
        "{gates}"
    );
    // It waits on the person as a proposal, never reported to the
    // Overseer as something to flag or answer.
    let mine: Vec<Value> = items(&repo)
        .into_iter()
        .filter(|i| i["item"] == gate.as_str())
        .collect();
    assert!(
        mine.iter().all(|i| i["kind"] == "proposal"),
        "the Overseer's own gate is a proposal: {mine:?}"
    );
    let log = text(&repo.call("overseer.conversation", &json!({ "conversation": id })));
    assert_eq!(
        log.matches("[report]").count(),
        1,
        "only the failed run is reported, never the proposal: {log}"
    );
    wait_quiet(&repo, &id);

    repo.call(
        "overseer.grant",
        &json!({ "kind": "create-task", "minutes": 10 }),
    );
    fail_a_run(&repo, "Second");
    let done = wait_action(&repo, |a| {
        a["kind"] == "create-task" && a["state"] == "done"
    });
    assert_eq!(done["consent"], "grant", "{done}");
    assert!(titled(&repo, "Look into the failure").is_some());
    let log = text(&wait_quiet(&repo, &id));
    assert_eq!(log.matches("[user]").count(), 0, "the person never spoke");
}

#[test]
fn a_runs_gate_reaches_the_conversation_and_is_answered_through_the_overseer() {
    let repo = repo();
    let id = open(&repo, &json!({ "work": [{ "say": "noted" }] }));
    let task = repo.task("Run a command", &["made.txt"]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "echo made > made.txt" }, "ask": true },
        { "commit": "Run the command" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    let gate = repo.wait_gate(&run);
    // Flags name a task by its key and a project by its name, never ids.
    let key = repo.call("task.get", &json!({ "project": "p", "id": task }))["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let line = wait_line(&repo, &id, "report", "tool-approval gate");
    assert_eq!(
        line,
        format!(
            "The run on {key} (project p) waits on you: a tool-approval gate. Answer it: \
             approve, approve-session, deny."
        )
    );
    assert!(!line.contains(&run) && !line.contains(&gate), "{line}");
    let item = items(&repo)
        .into_iter()
        .find(|i| i["item"] == gate.as_str())
        .expect("the gate waits in attention");
    assert_eq!(item["kind"], "gate");
    assert_eq!(item["run"], run.as_str());
    assert_eq!(item["method"], "gate.answer");
    // The Overseer woke to say so, with nobody asking.
    let woke = wait_turns(&repo, &id, 1);
    assert_eq!(woke["conversation"]["turns"], 1, "{}", text(&woke));

    // An agent's tool approval is the person's alone: the Overseer cannot
    // answer it on its own, nor pass on the person's words for it.
    let answer = json!({ "mcp": "overseer_answer",
                         "arguments": { "item": gate, "choice": "approve" } });
    rescript(
        &repo,
        &json!({ "when": [
            { "contains": "Nobody has spoken", "steps": [answer] },
            { "contains": "approve it", "steps": [answer] },
        ], "work": [{ "say": "ok" }] }),
    );
    fail_a_run(&repo, "Something else");
    wait_line(&repo, &id, "assistant", "overseer_answer said:");
    let log = text(&wait_quiet(&repo, &id));
    assert!(log.contains("only your person answers this"), "{log}");
    assert!(repo.call("gate.get", &json!({ "gate": gate }))["answer"].is_null());

    let log = text(&say(&repo, &id, "approve it"));
    assert!(
        log.contains("your person answers a gate themselves"),
        "{log}"
    );
    assert!(repo.call("gate.get", &json!({ "gate": gate }))["answer"].is_null());

    // The person answers it in the needs-you list, through the same method.
    repo.call(
        "overseer.answer",
        &json!({ "item": gate, "choice": "approve" }),
    );
    repo.wait_state(&run, "ready");
    assert!(repo.log_text(&run).contains("a person answered approve"));
    assert!(!items(&repo).iter().any(|i| i["item"] == gate.as_str()));
}

#[test]
fn a_runs_pull_request_flags_its_person_once_and_merges_on_their_word() {
    let repo = Repo::with_github(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ));
    let id = open(&repo, &json!({ "work": [{ "say": "noted" }] }));
    let task = repo.task("Add a", &["src/**"]);
    let script =
        json!({ "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "pr-open");
    let line = wait_line(&repo, &id, "report", "opened pull request #1");
    let key = repo.call("task.get", &json!({ "project": "p", "id": task }))["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        line,
        format!("The run on {key} (project p) opened pull request #1. Answer: merge, or dismiss.")
    );
    // Two more sweeps: still once.
    std::thread::sleep(Duration::from_secs(5));
    let t = wait_turns(&repo, &id, 1);
    let log = text(&t);
    assert_eq!(log.matches("opened pull request").count(), 1, "{log}");
    assert_eq!(t["conversation"]["turns"], 1, "one turn of its own: {log}");
    let item = items(&repo)
        .into_iter()
        .find(|i| i["item"] == run.as_str())
        .expect("it waits in attention");
    assert_eq!(item["kind"], "pr");
    assert_eq!(item["choices"], json!(["merge", "dismiss"]));

    rescript(
        &repo,
        &json!({ "when": [{ "contains": "merge it", "steps": [
            { "mcp": "overseer_answer", "arguments": { "item": run, "choice": "merge" } },
        ] }], "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "merge it");
    repo.wait_state(&run, "landed");
    assert!(repo.gh().pull(1).unwrap().merged, "GitHub merged it");
    wait_line(
        &repo,
        &id,
        "report",
        "pull request #1 merged and the task landed",
    );
}

#[test]
fn an_unwilling_overseer_starts_no_turn_of_its_own() {
    let repo = repo();
    repo.call("overseer.willing", &json!({ "willing": false }));
    let id = open(&repo, &json!({ "work": [{ "say": "noted" }] }));
    let run = fail_a_run(&repo, "Doomed");
    // The person still sees it, at no cost.
    let line = wait_line(&repo, &id, "report", &run_key(&repo, &run));
    assert!(
        line.contains("failed. Answer: retry, or dismiss."),
        "{line}"
    );
    std::thread::sleep(Duration::from_secs(5));
    let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
    assert_eq!(t["conversation"]["turns"], 0, "{}", text(&t));
    assert_eq!(t["conversation"]["state"], "idle");
    assert_eq!(t["conversation"]["spentUsd"], 0.0);
    // Turned on again, it does not wake for what came in while it was off.
    repo.call("overseer.willing", &json!({ "willing": true }));
    std::thread::sleep(Duration::from_secs(5));
    let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
    assert_eq!(t["conversation"]["turns"], 0, "{}", text(&t));
}

#[test]
fn the_demo_script_plans_dispatches_flags_and_merges_without_a_model() {
    // The demo has no GitHub: its runs merge here (`landing.local`).
    let repo = Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\nlanding:\n  local: true\n"
    ));
    // Runs the Overseer dispatches play this script: the core's own
    // environment carries it to them.
    let run_script = repo.session.home.path().join("run-script.json");
    std::fs::write(
        &run_script,
        json!({ "work": [{ "write": "src/forecast.py", "content": "cached\n" },
                         { "commit": "Cache the forecast" }] })
        .to_string(),
    )
    .unwrap();
    assert!(repo.session.run(&["core", "stop"]).status.success());
    let _core = repo
        .session
        .start_foreground_with(&[("DISPATCH_FAKE_SCRIPT", run_script.to_str().unwrap())]);

    let demo = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../demo/overseer-script.json"
    ))
    .unwrap()
    .replace("\"pocket-weather\"", "\"p\"");
    let id = open(&repo, &serde_json::from_str(&demo).unwrap());
    let log = text(&say(&repo, &id, "add offline mode"));
    assert!(log.contains("overseer_create_plan said:"), "{log}");
    let plan = wait_action(&repo, |a| a["kind"] == "create-plan");
    assert_eq!(plan["state"], "done", "{plan}");
    assert_eq!(
        plan["tasks"].as_array().unwrap().len(),
        4,
        "a milestone and 3: {plan}"
    );
    let run = plan["runs"][0].as_str().unwrap().to_owned();
    assert_eq!(repo.run(&run)["task"], plan["tasks"][1], "the first task");

    repo.wait_state(&run, "ready");
    wait_line(&repo, &id, "report", "has no pull request");
    wait_line(&repo, &id, "assistant", "Something needs you");
    wait_quiet(&repo, &id);
    let log = text(&say(&repo, &id, "merge it"));
    assert!(log.contains("overseer_answer said:"), "{log}");
    repo.wait_state(&run, "landed");
}
