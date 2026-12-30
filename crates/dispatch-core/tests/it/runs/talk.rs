//! `run.message`: the person talking to a run's agent. Between turns it
//! resumes the agent with their words; mid-turn the agent hears them at its
//! next tool call; an ended run refuses. Every agent is the fake.

use serde_json::json;

use super::Repo;

/// The `person` lines of a run's log.
fn person_lines(repo: &Repo, run: &str) -> Vec<String> {
    repo.log_text(run)
        .lines()
        .filter(|l| l.starts_with("[person]"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_message_to_a_ready_run_resumes_its_agent_with_the_persons_words() {
    let repo = Repo::new("");
    let task = repo.task("Add a", &[]);
    let script = json!({ "echoPrompt": true,
        "when": [{ "contains": "Your person says", "steps": [
            { "write": "src/c.txt", "content": "c\n" }, { "commit": "Add c too" }] }],
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "ready");

    let sent = repo.call(
        "run.message",
        &json!({ "run": run, "text": "Also add c, please." }),
    );
    assert_eq!(
        sent["state"], "delivered",
        "between turns it goes at once: {sent}"
    );
    // Its agent changes things, so the run goes back through review.
    repo.wait_run(&run, |r| r["state"] != "ready");
    let back = repo.wait_state(&run, "ready");
    let log = repo.log_text(&run);
    assert!(
        log.contains("prompt: # Your person says\n\nAlso add c, please."),
        "{log}"
    );
    let id = sent["id"].as_str().unwrap();
    assert_eq!(
        person_lines(&repo, &run),
        [
            format!("[person] sending {id}: Also add c, please."),
            format!("[person] delivered {id}"),
        ]
    );
    let diff = repo.call("run.diff", &json!({ "run": back["id"] }));
    assert!(diff["files"].to_string().contains("src/c.txt"), "{diff}");
}

#[test]
fn a_second_message_reaches_an_agent_still_exiting_from_the_first() {
    let repo = Repo::new("security:\n  when: never\n");
    let task = repo.task("Add a", &[]);
    // It calls no tool while it answers, so the second message waits for
    // the turn to end; and it takes a while to exit, as Claude Code does.
    let script = json!({ "echoPrompt": true, "exitDelayMs": 2000,
        "when": [{ "contains": "Your person says", "steps": [
            { "say": "Reading." }, { "sleepMs": 1500 }] }],
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "ready");
    repo.call("run.message", &json!({ "run": run, "text": "First." }));
    repo.wait_run(&run, |_| {
        repo.log_text(&run).contains("[assistant] Reading.")
    });
    let second = repo.call("run.message", &json!({ "run": run, "text": "Second." }));
    assert_eq!(second["state"], "queued", "mid-turn it waits: {second}");

    let heard = "prompt: # Your person says\n\nSecond.";
    repo.wait_run(&run, |r| {
        assert_ne!(r["state"], "failed", "{r}");
        r["state"] == "ready" && repo.log_text(&run).contains(heard)
    });
}

#[test]
fn a_message_mid_turn_reaches_the_agent_at_its_next_tool_call() {
    let repo = Repo::new("");
    let task = repo.task("Run two commands", &[]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": "ls" }, "ask": true },
        { "tool": "Bash", "input": { "command": "true" } },
        { "write": "x.txt", "content": "x\n" },
        { "commit": "Add x" },
    ] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    let gate = repo.wait_gate(&run);
    let sent = repo.call(
        "run.message",
        &json!({ "run": run, "text": "Keep it short." }),
    );
    assert_eq!(sent["state"], "queued", "mid-turn it waits: {sent}");
    let id = sent["id"].as_str().unwrap().to_owned();
    assert_eq!(
        person_lines(&repo, &run),
        [format!("[person] sending {id}: Keep it short.")]
    );
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "approve" }));
    repo.wait_state(&run, "ready");
    let log = repo.log_text(&run);
    assert!(
        log.contains("hook said: [Dispatch] Your person says, while you work:\n\nKeep it short."),
        "{log}"
    );
    assert_eq!(
        person_lines(&repo, &run)[1],
        format!("[person] delivered {id}")
    );
    assert_eq!(
        log.matches("Keep it short.").count(),
        2,
        "heard once, besides its own line: {log}"
    );
}

#[test]
fn a_link_reaches_a_runs_agent_as_what_it_names() {
    let repo = Repo::new("");
    let task = repo.task("Add a", &[]);
    let other = repo.task("Add b", &[]);
    let script = json!({ "echoPrompt": true,
        "work": [{ "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "ready");
    let on = repo.call("run.get", &json!({ "run": run }))["project"].clone();
    let on = on.as_str().unwrap();
    let typed = format!("After [Add b](dispatch:task/{on}/{other}), please.");
    let sent = repo.call("run.message", &json!({ "run": run, "text": typed }));
    let heard = format!("prompt: # Your person says\n\nAfter {other}, please.\n\n[What your");
    repo.wait_run(&run, |_| repo.log_text(&run).contains(&heard));
    let log = repo.log_text(&run);
    assert!(log.contains(&format!("- {other}: the task ")), "{log}");
    let id = sent["id"].as_str().unwrap();
    assert_eq!(
        person_lines(&repo, &run)[0],
        format!("[person] sending {id}: {typed}"),
        "its log keeps what was typed"
    );
}

#[test]
fn an_ended_run_refuses_a_message_and_says_to_start_a_new_one() {
    let repo = Repo::new("");
    let task = repo.task("Doomed", &[]);
    let run = repo.start(
        &task,
        "claude",
        &json!({ "fail": "boom", "work": [] }),
        &json!({}),
    );
    repo.wait_state(&run, "failed");
    let refused = repo.refused("run.message", &json!({ "run": run, "text": "hello?" }));
    assert!(
        refused.contains("failed, so its agent is gone; start a new run"),
        "{refused}"
    );
    assert_eq!(person_lines(&repo, &run), Vec::<String>::new());
    // And starting one works: the failed run gave its task back.
    assert_task_given_back(&repo, &task);
}

/// A new run can start on `task`: no ended run still holds it.
pub fn assert_task_given_back(repo: &Repo, task: &str) {
    let mut last = String::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_mins(1);
    while std::time::Instant::now() < deadline {
        let out = repo.session.run(&[
            "call",
            "run.start",
            &json!({ "project": "p", "task": task, "agent": "claude",
                     "program": "/usr/bin/true" })
            .to_string(),
        ]);
        if out.status.success() {
            return;
        }
        last = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("the task stayed held: {last}");
}
