//! A command its person ran from an Overseer conversation: held in a
//! terminal tied to that conversation, which is told once how it ended and
//! may read it, and no other, meanwhile.

use serde_json::{Value, json};

use super::first::{rescript, wait_line, wait_turns};
use super::talk::{open, say, text};
use crate::common::{kill, wait_for};
use crate::runs::Repo;

/// Run `command` from `conversation`, in the project's folder; its terminal.
fn run(repo: &Repo, conversation: &str, command: &str) -> String {
    let t = repo.call(
        "overseer.runCommand",
        &json!({ "conversation": conversation, "command": command, "cwd": repo.dir }),
    );
    assert_eq!(t["conversation"], conversation, "{t}");
    t["id"].as_str().unwrap().to_owned()
}

/// What the conversation was told of commands, in order.
fn told(repo: &Repo, conversation: &str) -> Vec<String> {
    repo.call(
        "overseer.conversation",
        &json!({ "conversation": conversation }),
    )["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| l["role"] == "command")
        .map(|l| l["text"].as_str().unwrap().to_owned())
        .collect()
}

/// What the operator reads of a command so far.
fn output(repo: &Repo, terminal: &str) -> Value {
    repo.call("overseer.commandOutput", &json!({ "terminal": terminal }))
}

#[test]
fn a_command_that_ends_tells_its_conversation_once_and_wakes_a_turn() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "when": [
            { "contains": "Nobody has spoken", "steps": [{ "say": "It built." }] },
        ], "work": [{ "say": "ok" }] }),
    );
    let before = say(&repo, &id, "how do I build?");
    let turns = before["conversation"]["turns"].as_u64().unwrap();

    let terminal = run(&repo, &id, "echo built");
    let line = wait_line(&repo, &id, "command", "built");
    assert!(
        line.starts_with("The command ended with exit code 0."),
        "{line}"
    );
    assert!(line.contains(repo.dir.to_str().unwrap()), "{line}");
    assert!(line.contains("```\necho built\n```"), "{line}");
    assert!(
        line.contains("[dispatch:command-output "),
        "fenced as data: {line}"
    );
    let woke = wait_turns(&repo, &id, turns + 1);
    assert!(text(&woke).contains("It built."), "{}", text(&woke));
    let said = woke["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["role"] == "command")
        .unwrap();
    assert_eq!(said["refs"]["item"], terminal.as_str());
    assert_eq!(said["refs"]["state"], "exited");

    // Nothing later about the same terminal says it again.
    repo.call("terminal.kill", &json!({ "terminal": terminal }));
    repo.call("terminal.remove", &json!({ "terminal": terminal }));
    assert_eq!(told(&repo, &id).len(), 1);
}

#[test]
fn a_failed_command_tells_its_code_and_only_the_plain_end_of_long_output() {
    let repo = Repo::new("");
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    run(
        &repo,
        &id,
        "echo first; seq 1 5000; printf '\\033[31mred\\033[0m end\\n'; exit 3",
    );
    let line = wait_line(&repo, &id, "command", "red end");
    assert!(
        line.starts_with("The command ended with exit code 3."),
        "{line}"
    );
    assert!(line.contains("4999\n5000\nred end\n"), "{line}");
    let printed = line.split("[dispatch:command-output ").nth(1).unwrap();
    assert!(!printed.contains("first"), "only its end: {line}");
    assert!(line.len() < 3_000, "{} bytes", line.len());
}

#[test]
fn closing_the_terminal_says_the_command_did_not_finish() {
    let repo = Repo::new("");
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    let terminal = run(&repo, &id, "echo begun; exec sleep 1000");
    wait_for(|| {
        output(&repo, &terminal)["output"]
            .as_str()
            .unwrap()
            .contains("begun")
    });
    repo.call("terminal.kill", &json!({ "terminal": terminal }));
    let line = wait_line(&repo, &id, "command", "did not finish");
    assert!(line.contains("its terminal was closed"), "{line}");
    assert!(line.contains("begun"), "{line}");
    repo.call("terminal.kill", &json!({ "terminal": terminal }));
    assert_eq!(told(&repo, &id).len(), 1);
}

/// Kill the core, and with `programs` every program and holder too.
fn stop_core(repo: &Repo, holder: Option<&str>) {
    let dir = repo.session.dir();
    let pid = |file: std::path::PathBuf| -> u32 {
        std::fs::read_to_string(file)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let core = pid(dir.join("core.pid"));
    let held = holder.map(|t| pid(dir.join("terminals").join(t).join("pids")));
    kill(core);
    wait_for(|| !crate::common::alive(core));
    if let Some(held) = held {
        kill(held);
        wait_for(|| !crate::common::alive(held));
    }
    let _ = std::fs::remove_file(repo.session.socket());
}

#[test]
fn a_restarted_core_tells_how_a_command_it_still_holds_ends_and_which_it_lost() {
    let repo = Repo::new("");
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    let go = repo.session.home.path().join("go");
    let held = run(
        &repo,
        &id,
        &format!(
            "while [ ! -e {} ]; do sleep 0.1; done; exit 4",
            go.display()
        ),
    );
    let lost = run(&repo, &id, "exec sleep 1000");
    repo.call("terminal.keep", &json!({ "terminal": lost }));

    stop_core(&repo, Some(&lost));

    let line = wait_line(&repo, &id, "command", "did not finish");
    assert!(line.contains("its terminal was lost"), "{line}");
    assert!(line.contains("exec sleep 1000"), "{line}");
    assert_eq!(output(&repo, &held)["command"]["state"], "running");
    // The shell a kept terminal comes back with is its person's, not the
    // command: nobody reads it as one.
    let refused = repo.refused("overseer.commandOutput", &json!({ "terminal": lost }));
    assert!(refused.contains("no command"), "{refused}");

    std::fs::write(&go, "").unwrap();
    wait_line(&repo, &id, "command", "exit code 4");
    assert_eq!(told(&repo, &id).len(), 2, "{:?}", told(&repo, &id));
}

#[test]
fn the_overseer_reads_a_command_still_running_and_never_what_was_typed_unseen() {
    let repo = Repo::new("");
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    let terminal = run(
        &repo,
        &id,
        "printf 'Password: '; stty -echo; read x; stty echo; echo; echo signed in; exec sleep 1000",
    );
    wait_for(|| {
        output(&repo, &terminal)["output"]
            .as_str()
            .unwrap()
            .contains("Password:")
    });
    repo.call(
        "terminal.send",
        &json!({ "terminal": terminal, "text": "hunter2", "enter": true }),
    );
    wait_for(|| {
        output(&repo, &terminal)["output"]
            .as_str()
            .unwrap()
            .contains("signed in")
    });
    rescript(
        &repo,
        &json!({ "work": [
            { "mcp": "overseer_commands", "arguments": {} },
            { "mcp": "overseer_command_output", "arguments": { "terminal": terminal } },
        ] }),
    );
    let log = text(&say(&repo, &id, "did it sign in?"));
    assert!(log.contains("overseer_commands said:"), "{log}");
    let read = log.split("overseer_command_output said:").nth(1).unwrap();
    assert!(read.contains("signed in"), "{log}");
    assert!(read.contains("running"), "{log}");
    assert!(read.contains("[dispatch:command-output "), "fenced: {log}");
    assert!(!log.contains("hunter2"), "{log}");
    assert_eq!(told(&repo, &id), Vec::<String>::new(), "it has not ended");

    repo.call("terminal.kill", &json!({ "terminal": terminal }));
    let line = wait_line(&repo, &id, "command", "did not finish");
    assert!(!line.contains("hunter2"), "{line}");
}

#[test]
fn an_overseer_reads_no_terminal_but_its_own_conversations_commands() {
    let repo = Repo::new("");
    let mine = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    let other = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    assert_ne!(mine, other);
    let theirs = run(&repo, &other, "echo other words; exec sleep 1000");
    let plain = repo.call(
        "terminal.run",
        &json!({ "command": "echo plain words; exec sleep 1000" }),
    )["id"]
        .clone();
    wait_for(|| {
        output(&repo, &theirs)["output"]
            .as_str()
            .unwrap()
            .contains("other words")
    });
    rescript(
        &repo,
        &json!({ "work": [
            { "mcp": "overseer_command_output", "arguments": { "terminal": theirs } },
            { "mcp": "overseer_command_output", "arguments": { "terminal": plain } },
            { "mcp": "overseer_commands", "arguments": {} },
            { "mcp": "overseer_commands", "arguments": { "conversation": other } },
        ] }),
    );
    let log = text(&say(&repo, &mine, "what do the others print?"));
    assert_eq!(log.matches("no command").count(), 2, "{log}");
    assert!(log.contains(r#"{"commands":[]}"#), "{log}");
    assert!(log.contains("only its own conversation"), "{log}");
    assert!(
        !log.contains("other words") && !log.contains("plain words"),
        "{log}"
    );
}

#[test]
fn only_the_person_starts_a_command() {
    let repo = Repo::new("");
    let id = open(&repo, &json!({ "work": [{ "say": "ok" }] }));
    let made = repo.dir.join("made.txt");
    let params = json!({
        "conversation": id, "command": format!("touch {}", made.display()), "cwd": repo.dir,
    });
    let (_, token) = repo.session.token_terminal_in(Some(&repo.dir));
    let out = repo.session.run_as(
        &token,
        &["call", "overseer.runCommand", &params.to_string()],
    );
    assert!(!out.status.success(), "a session ran it");
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(
        why.contains("forbidden") || why.contains("operator"),
        "{why}"
    );
    let listed = repo.call("overseer.commands", &json!({ "conversation": id }));
    assert_eq!(listed["commands"], json!([]), "nothing started");
    assert!(!made.exists());

    // Nor is one started where nobody would hear of it, or hiding text.
    let hidden = repo.refused(
        "overseer.runCommand",
        &json!({ "conversation": id, "command": "echo \u{202e}hi", "cwd": repo.dir }),
    );
    assert!(hidden.contains("hidden character"), "{hidden}");
    repo.call("overseer.end", &json!({ "conversation": id }));
    let over = repo.refused("overseer.runCommand", &params);
    assert!(over.contains("has ended"), "{over}");
}
