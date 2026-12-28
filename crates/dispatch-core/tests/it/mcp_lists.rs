//! What the MCP's list tools tell an agent: what it needs to choose, how
//! many there are, and never the whole of each. The core's own answers,
//! which other clients read, stay as they are.

use serde_json::{Value, json};

use crate::mcp::Mcp;
use crate::overseer::talk::{open, say, text};
use crate::runs::Repo;

/// Prints 300 lines after the test that failed, then fails.
const FAILING: &str = "verifySteps:\n  - name: tests\n    command: \"echo 'test a::early ... FAILED'; \
                       seq 1 300; false\"\n";

fn bytes(v: &Value) -> usize {
    v.to_string().len()
}

fn agent(repo: &Repo) -> Mcp {
    Mcp::start(&repo.session, &repo.dir, &[], "agent")
}

/// A run whose check failed, and its id.
fn failed_run(repo: &Repo) -> String {
    let task = repo.task("Add b", &["src/**"]);
    let work = json!({ "work": [{ "write": "src/b.txt", "content": "b\n" }, { "commit": "b" }] });
    let id = repo.start(
        &task,
        "claude",
        &work,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "checks-failed");
    id
}

#[test]
fn task_list_says_what_choosing_needs_and_task_get_the_rest() {
    let repo = Repo::new("");
    let first = repo.task("First", &["src/a/**"]);
    let body = format!(
        "## Description\n\nTeach the parser commas.\n\n{}",
        "x ".repeat(6000)
    );
    let made = repo.call(
        "task.create",
        &json!({ "project": "p", "title": "Second", "body": body, "priority": "high",
                 "blockedBy": [first], "writes": ["src/b.rs"], "labels": ["bug"] }),
    );
    let second = made["task"]["id"].as_str().unwrap();
    let mut mcp = agent(&repo);

    let got = mcp.tool("task_list", &json!({ "project": "p" }))["structuredContent"].clone();
    assert_eq!(got["count"], 2, "{got:#}");
    let find = |list: &Value, id: &str| {
        let all = list["tasks"].as_array().unwrap();
        all.iter().find(|t| t["id"] == id).unwrap().clone()
    };
    let t = find(&got, second);
    let whole = find(&repo.call("task.list", &json!({ "project": "p" })), second);
    assert_eq!(t["key"], whole["key"], "{t:#}");
    for field in [
        "title",
        "status",
        "priority",
        "blockedBy",
        "writes",
        "labels",
    ] {
        assert_eq!(t["fields"][field], whole["fields"][field], "{field}: {t:#}");
    }
    let about = t["about"].as_str().unwrap();
    assert!(
        about.starts_with("Teach the parser commas.") && about.ends_with('…'),
        "{about}"
    );
    assert!(t["fields"].get("body").is_none(), "a cut one is no `body`");
    assert!(got["leftOut"].as_str().unwrap().contains("task_get"));
    assert_eq!(find(&got, &first)["blocks"], json!([second]));
    assert!(bytes(&t) < 5500, "{} bytes", bytes(&t));
    assert!(whole["fields"]["body"] == body.as_str(), "the core's own");

    let one = mcp.tool("task_get", &json!({ "project": "p", "id": second }));
    assert_eq!(one["structuredContent"]["fields"]["body"], body.as_str());
    let full = mcp.tool("task_list", &json!({ "project": "p", "full": true }));
    assert_eq!(
        find(&full["structuredContent"], second),
        whole,
        "asked for whole"
    );
}

/// A duplicate under another title, on a board past what a list describes
/// whole: its start is there, and `text` finds it by any of its words.
#[test]
fn a_long_task_list_still_finds_a_task_by_its_description() {
    let repo = Repo::new("");
    let make = |title: &str, body: &str| {
        let made = repo.call(
            "task.create",
            &json!({ "project": "p", "title": title, "body": body }),
        );
        made["task"]["id"].as_str().unwrap().to_owned()
    };
    let filler = "Keep what works. ".repeat(60);
    for n in 0..30 {
        make(&format!("Chore {n}"), &filler);
    }
    let twin = make(
        "Harden sync",
        &format!("{filler}\n\nPhotos vanish when an Upload retries."),
    );
    let mut mcp = agent(&repo);

    let all = mcp.tool("task_list", &json!({ "project": "p" }))["structuredContent"].clone();
    assert_eq!(all["count"], 31);
    for t in all["tasks"].as_array().unwrap() {
        assert!(t["about"].as_str().unwrap().starts_with("Keep what"), "{t}");
    }

    let found = mcp.tool(
        "task_list",
        &json!({ "project": "p", "text": "upload photos" }),
    )["structuredContent"]
        .clone();
    assert_eq!(
        (&found["count"], &found["searched"]),
        (&json!(1), &json!(31))
    );
    let t = &found["tasks"][0];
    assert_eq!(t["id"], twin.as_str());
    let body = t["fields"]["body"].as_str().unwrap();
    assert!(
        body.ends_with("Photos vanish when an Upload retries."),
        "whole"
    );

    for wrong in [json!({ "text": 3 }), json!({ "full": "yes" })] {
        let mut asked = wrong.clone();
        asked["project"] = json!("p");
        let got = mcp.tool("task_list", &asked);
        assert_eq!(got["isError"], true, "{wrong} is refused: {got}");
    }
}

#[test]
fn run_list_names_the_failed_check_and_run_outcome_has_all_of_it() {
    let repo = Repo::new(FAILING);
    let id = failed_run(&repo);
    let mut mcp = agent(&repo);

    let got = mcp.tool("run_list", &json!({}))["structuredContent"].clone();
    assert_eq!(got["count"], 1, "{got:#}");
    let (r, whole) = (&got["runs"][0], repo.run(&id));
    for field in [
        "id", "project", "task", "agent", "state", "writes", "reason",
    ] {
        assert_eq!(r[field], whole[field], "{field}: {r:#}");
    }
    assert_eq!(r["branch"], whole["worktree"]["branch"], "{r:#}");
    assert_eq!(r["checks"], json!([{ "name": "tests", "ok": false }]));
    assert!(bytes(r) < 600, "{} bytes: {r:#}", bytes(r));

    let outcome = mcp.tool("run_outcome", &json!({ "run": id }))["structuredContent"].clone();
    assert_eq!(
        outcome["verified"][0]["output"], whole["checks"][0]["output"],
        "{outcome:#}"
    );
    assert_eq!(outcome["more"]["worktree"], whole["worktree"]);
}

#[test]
fn the_overseers_attention_keeps_the_failure_and_cuts_the_output_around_it() {
    let repo = Repo::new(FAILING);
    failed_run(&repo);
    let whole = repo.call("overseer.attention", &json!({}));
    assert!(whole.to_string().contains("\\n150\\n"), "the core's own");

    let id = open(
        &repo,
        &json!({ "work": [{ "mcp": "overseer_attention", "arguments": {}, "ask": true }] }),
    );
    let log = text(&say(&repo, &id, "what waits?"));
    let seen = &log[log.find("overseer_attention said").expect(&log)..];
    assert!(seen.contains("test a::early ... FAILED"), "{seen}");
    assert!(seen.contains("checks-failed") && seen.contains("send-back"));
    assert!(seen.contains("lines cut)"), "it says so: {seen}");
    assert!(!seen.contains("\\n150\\n"), "{seen}");
    assert!(seen.contains("300"), "the last line stays: {seen}");
}
