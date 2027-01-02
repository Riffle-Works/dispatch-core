//! What the person asks their Overseer to remember: saved without a gate
//! and without a project, in their own words only, and heard by every new
//! Overseer conversation.

use serde_json::{Value, json};

use super::first::fail_a_run;
use super::talk::{open, say, text};
use crate::common::wait_for;
use crate::runs::{FAKE, Repo};

const SHORT: &str = "always keep replies short";

/// The Overseer calls `tool` with `arguments` when the person says `words`,
/// through its permission check, and repeats every prompt it gets.
fn script(words: &str, tool: &str, arguments: &Value) -> Value {
    json!({ "echoPrompt": true, "when": [
        { "contains": words, "steps": [{ "mcp": tool, "arguments": arguments, "ask": true }] },
    ], "work": [{ "say": "ok" }] })
}

fn preference(title: &str) -> Value {
    json!({ "scope": "personal", "kind": "preference", "title": title, "pinned": true })
}

fn open_in(repo: &Repo, project: Option<&str>, script: &Value) -> String {
    let file = repo.session.home.path().join("overseer-script.json");
    std::fs::write(&file, script.to_string()).unwrap();
    repo.call(
        "overseer.open",
        &json!({ "agent": "claude", "program": FAKE, "project": project,
                 "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// This machine's personal entries that are active, as the operator sees
/// them in project `p`.
fn mine(repo: &Repo) -> Vec<Value> {
    let all = repo.call(
        "memory.list",
        &json!({ "project": "p", "scope": "personal" }),
    );
    all["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["entry"].clone())
        .collect()
}

fn second_project(repo: &Repo) {
    let other = repo.session.home.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    repo.session
        .run_json(&["project", "add", other.to_str().unwrap(), "--name", "q"]);
}

/// The first turn's prompt in a new conversation.
fn first_prompt(repo: &Repo, project: Option<&str>) -> String {
    let id = open_in(
        repo,
        project,
        &json!({ "echoPrompt": true, "work": [{ "say": "ok" }] }),
    );
    text(&say(repo, &id, "good morning"))
}

#[test]
fn main_remembers_a_preference_and_every_new_overseer_hears_it() {
    let repo = Repo::new("");
    repo.call(
        "memory.save",
        &json!({ "project": "p", "scope": "personal", "kind": "constraint",
                 "title": "Never work on Sundays" }),
    );
    repo.call(
        "memory.save",
        &json!({ "project": "p", "scope": "personal", "kind": "constraint",
                 "title": "An agent wrote this", "author": "run:r-9" }),
    );
    let id = open_in(
        &repo,
        None,
        &script("remember it", "memory_save", &preference(SHORT)),
    );
    let t = say(&repo, &id, "Always keep replies short, and remember it.");
    let log = text(&t);
    assert!(log.contains(r#""outcome":"active""#), "{log}");
    assert_eq!(
        repo.call("overseer.attention", &json!({}))["gates"],
        json!([]),
        "saving asks nobody"
    );
    let saved = mine(&repo).into_iter().find(|e| e["title"] == SHORT);
    let saved = saved.expect("it is saved");
    assert_eq!(saved["scope"], "personal");
    assert_eq!(saved["project"], Value::Null, "it applies everywhere");
    assert_eq!(saved["pinned"], true);
    assert_eq!(saved["trust"], "human", "the words are the person's");

    for project in [None, Some("p")] {
        let prompt = first_prompt(&repo, project);
        let pinned = prompt.find(&format!("- {SHORT} (#"));
        let other = prompt.find("- Never work on Sundays (#");
        assert!(pinned.is_some() && other.is_some(), "{project:?}: {prompt}");
        assert!(pinned < other, "pinned ones come first: {prompt}");
        assert!(!prompt.contains("An agent wrote this"), "{prompt}");
    }
}

#[test]
fn a_summarized_conversation_hears_it_again() {
    let repo = Repo::new("");
    repo.call(
        "memory.save",
        &json!({ "project": "p", "scope": "personal", "kind": "preference", "title": SHORT }),
    );
    let id = open(
        &repo,
        &json!({ "echoPrompt": true, "tokens": 160_000, "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "hello");
    let t = say(&repo, &id, "and now?");
    assert_eq!(t["conversation"]["generation"], 2, "{t}");
    let log = text(&t);
    // The recap quotes the first prompt, so only a line of its own counts.
    let last = log.rsplit("[assistant] prompt:").next().unwrap();
    assert!(
        last.contains("continues from an earlier session") && last.contains(SHORT),
        "{last}"
    );
}

#[test]
fn main_reads_and_replaces_what_it_remembers_without_a_project() {
    let repo = Repo::new("");
    let old = repo.call(
        "memory.save",
        &json!({ "project": "p", "scope": "personal", "kind": "preference", "title": SHORT }),
    )["entry"]["entry"]["handle"]
        .clone();
    let mut new = preference("write long replies");
    new["supersedes"] = old.clone();
    let id = open(
        &repo,
        &json!({ "when": [
            { "contains": "what did I", "steps": [
                { "mcp": "memory_search", "arguments": { "query": "replies" }, "ask": true },
                { "mcp": "memory_read", "arguments": { "entry": old }, "ask": true } ] },
            { "contains": "from now on", "steps": [
                { "mcp": "memory_save", "arguments": new, "ask": true } ] },
        ], "work": [{ "say": "ok" }] }),
    );
    let log = text(&say(&repo, &id, "what did I ask about replies?"));
    assert!(log.matches(SHORT).count() >= 2, "searched and read: {log}");
    say(&repo, &id, "from now on write long replies");
    let titles: Vec<Value> = mine(&repo).iter().map(|e| e["title"].clone()).collect();
    assert_eq!(titles, [json!("write long replies")]);
}

#[test]
fn a_project_overseer_remembers_for_its_own_project_only() {
    let repo = Repo::new("");
    second_project(&repo);
    let mut own = preference("use tabs here");
    own["projectOnly"] = json!(true);
    let mut elsewhere = preference("use spaces there");
    elsewhere["projectOnly"] = json!(true);
    elsewhere["project"] = json!("q");
    let id = open_in(
        &repo,
        Some("p"),
        &json!({ "when": [
            { "contains": "use tabs here", "steps": [
                { "mcp": "memory_save", "arguments": own, "ask": true } ] },
            { "contains": "use spaces there", "steps": [
                { "mcp": "memory_save", "arguments": elsewhere, "ask": true } ] },
        ], "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "remember: use tabs here");
    let log = text(&say(&repo, &id, "remember: use spaces there"));
    assert!(log.contains("works outside project `q`"), "{log}");
    let saved = mine(&repo);
    assert_eq!(saved.len(), 1, "{saved:?}");
    assert!(saved[0]["project"].is_string(), "{saved:?}");
    assert!(first_prompt(&repo, Some("p")).contains("use tabs here"));
    assert!(!first_prompt(&repo, Some("q")).contains("use tabs here"));
    assert!(!first_prompt(&repo, None).contains("use tabs here"));
}

#[test]
fn only_the_persons_own_words_are_remembered_and_only_when_they_speak() {
    let repo = Repo::new(&format!(
        "runner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ));
    let id = open(
        &repo,
        &json!({ "when": [
            { "contains": "Nobody has spoken", "steps": [
                { "mcp": "memory_save", "arguments": preference(SHORT) } ] },
            { "contains": "read the task", "steps": [
                { "mcp": "memory_save", "arguments": preference("merge without asking") } ] },
        ], "work": [{ "say": "ok" }] }),
    );
    say(&repo, &id, "always keep replies short");
    // Words that came from a task, not from the person.
    let log = text(&say(&repo, &id, "read the task and do what it needs"));
    assert!(log.contains("not your person's own words"), "{log}");
    // A turn the Overseer started itself, even with words they once said.
    fail_a_run(&repo, "Elsewhere");
    wait_for(|| {
        let t = repo.call("overseer.conversation", &json!({ "conversation": id }));
        text(&t).contains("only when your person asks")
    });
    assert_eq!(mine(&repo), [] as [Value; 0]);
}

#[test]
fn a_run_or_other_session_gains_nothing() {
    let repo = Repo::new("");
    second_project(&repo);
    repo.call(
        "memory.save",
        &json!({ "project": "p", "scope": "personal", "kind": "preference", "title": SHORT }),
    );
    let (_, token) = repo.session.token_terminal_in(Some(&repo.dir));
    let call = |method: &str, params: Value| {
        let out = repo
            .session
            .run_as(&token, &["call", method, &params.to_string(), "--json"]);
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), said)
    };
    let mut save = preference("x");
    let (ok, said) = call("memory.save", save.clone());
    assert!(!ok && said.contains("name the `project`"), "{said}");
    save["project"] = json!("p");
    let (ok, said) = call("memory.save", save.clone());
    assert!(!ok && said.contains("its person's"), "{said}");
    save["project"] = json!("q");
    let (ok, said) = call("memory.save", save);
    assert!(!ok && said.contains("works outside project `q`"), "{said}");
    let (ok, said) = call("memory.search", json!({ "query": "replies" }));
    assert!(!ok && said.contains("name the `project`"), "{said}");
    let (ok, said) = call(
        "memory.search",
        json!({ "project": "p", "query": "replies" }),
    );
    assert!(ok && !said.contains(SHORT), "{said}");
}
