//! A conversation goes on when its agent's context fills up: the agent
//! compacts it in the same session and is told again what Dispatch keeps.
//! Only a session that cannot go on is replaced, from a written summary.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::context::open;
use super::talk::{say, text, wait_quiet};
use crate::runs::Repo;

/// A scripted agent that compacts when told "compact now".
struct Talk {
    repo: Repo,
    agent: &'static str,
    heard: PathBuf,
    id: String,
}

impl Talk {
    fn new(agent: &'static str, script: &Value) -> Talk {
        let repo = Repo::new("");
        let heard = repo.session.home.path().join("heard.jsonl");
        let id = open(&repo, agent, &Talk::script(&heard, script));
        Talk {
            repo,
            agent,
            heard,
            id,
        }
    }

    fn script(heard: &std::path::Path, more: &Value) -> Value {
        let mut script = json!({ "heard": heard, "work": [{ "say": "noted" }] });
        for (k, v) in more.as_object().unwrap() {
            script[k] = v.clone();
        }
        let mut when = vec![json!({ "contains": "compact now",
            "steps": [{ "compact": true }, { "say": "going on" }] })];
        when.extend(more["when"].as_array().cloned().unwrap_or_default());
        script["when"] = Value::from(when);
        script
    }

    /// Have the agent play `script` from its next turn on.
    fn now(&self, script: &Value) {
        let home = self.repo.session.home.path();
        let file = home.join(format!("{}-script.json", self.agent));
        std::fs::write(file, Talk::script(&self.heard, script).to_string()).unwrap();
    }

    /// Stop the core and the agent waiting in it: the next turn resumes.
    fn restart(&self) {
        let session = &self.repo.session;
        assert!(session.run(&["core", "stop"]).status.success());
        let deadline = Instant::now() + Duration::from_mins(1);
        while session.socket().exists() {
            assert!(Instant::now() < deadline, "the core did not stop");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Say `words` and wait for the turn that hears them to end. A turn that
    /// lost its session gives them back and starts again: for a moment in
    /// between the conversation is idle, and has them still to say.
    fn say(&self, words: &str) -> Value {
        let mut t = say(&self.repo, &self.id, words);
        let deadline = Instant::now() + Duration::from_mins(1);
        while t["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["role"] == "user" && l["delivered"] == false)
        {
            assert!(Instant::now() < deadline, "never heard: {t:#}");
            std::thread::sleep(Duration::from_millis(50));
            t = wait_quiet(&self.repo, &self.id);
        }
        t
    }

    /// What the agent was told at `event`, each since the last look.
    fn heard(&self, event: &str) -> Vec<String> {
        let raw = std::fs::read_to_string(&self.heard).unwrap_or_default();
        let _ = std::fs::remove_file(&self.heard);
        raw.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["event"] == event)
            .map(|v| v["text"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What Dispatch told it after compacting, its parts put in order.
    fn state(&self) -> String {
        let mut parts = self.heard("SessionStart");
        parts.sort_by_key(|p| {
            let n = p.split("part ").nth(1).and_then(|r| r.split(' ').next());
            n.and_then(|n| n.parse::<u32>().ok()).unwrap_or(0)
        });
        parts.concat()
    }
}

fn notices(transcript: &Value) -> usize {
    text(transcript).matches("[notice]").count()
}

#[test]
fn compacting_keeps_the_same_conversation_and_shows_nothing() {
    let t = Talk::new("claude", &json!({}));
    let first = t.say("hello");
    t.say("compact now");
    let last = t.say("compact now, again");
    let c = &last["conversation"];
    assert_eq!(c["agentSession"], first["conversation"]["agentSession"]);
    assert_eq!(
        (&c["generation"], &c["compactions"]),
        (&json!(1), &json!(2))
    );
    assert_eq!(notices(&last), 0, "{}", text(&last));
    assert!(!text(&last).contains("[error]"), "{}", text(&last));
    let log = t.repo.session.log();
    assert!(
        log.contains(&format!("overseer {}: compacted, 2 so far", t.id)),
        "{log}"
    );
    let told = t.heard("PreCompact");
    assert_eq!(told.len(), 2);
    assert!(
        told[0].contains("Every correction they made"),
        "{}",
        told[0]
    );
}

#[test]
fn what_the_person_asked_it_to_remember_is_told_again_after_compacting() {
    let t = Talk::new("claude", &json!({}));
    t.say("hello");
    // Saved after the session began, so only the compaction can tell it.
    let title = "always keep replies short";
    t.repo.call(
        "memory.save",
        &json!({ "project": "p", "scope": "personal", "kind": "preference", "title": title }),
    );
    t.say("compact now");
    let told = t.state();
    assert!(told.contains(title), "{told}");
}

#[test]
fn an_early_message_is_found_whole_after_several_compactions_and_only_in_its_own_chat() {
    let find = json!({ "mcp": "overseer_history", "arguments": { "text": "ship heron" } });
    let when = json!([{ "contains": "when do we", "steps": [find] }]);
    let t = Talk::new("claude", &json!({ "when": when }));
    let early = format!("Heron: ship on Tuesday. {}the end", "why so. ".repeat(900));
    t.say(&early);
    for n in 0..3 {
        t.heard("SessionStart");
        t.say(&format!("compact now {n} {}", "x".repeat(9_000)));
    }
    assert!(
        !t.state().contains("ship on Tuesday"),
        "too old to be told again"
    );
    let last = t.say("when do we go?");
    assert_eq!(last["conversation"]["compactions"], 3);
    assert!(
        text(&last)
            .split("overseer_history said:")
            .nth(1)
            .is_some_and(|said| said.contains(&early) && said.contains("\"who\":\"person\"")),
        "{}",
        text(&last)
    );
    let other = open(&t.repo, "claude", &json!({ "when": when }));
    let said = text(&say(&t.repo, &other, "when do we go?"));
    assert!(said.contains("\"count\":0"), "{said}");
    assert!(!said.contains("why so."), "another chat's words: {said}");
}

#[test]
fn what_the_agent_is_told_again_is_what_the_core_has_now() {
    let make = json!({ "mcp": "overseer_create_task",
        "arguments": { "project": "p", "title": "Login page" } });
    let t = Talk::new(
        "claude",
        &json!({ "when": [{ "contains": "please make it", "steps": [make] }] }),
    );
    t.say("please make it");
    t.repo.call(
        "overseer.grant",
        &json!({ "kind": "requeue", "minutes": 60 }),
    );
    let long = format!("compact now. {}the last word", "Keep it blue. ".repeat(300));
    t.say(&long);
    let state = t.state();
    assert!(state.starts_with("[Dispatch keeps, part 1 of "), "{state}");
    for told in [
        "You are this machine's Dispatch Overseer",
        "This core's projects",
        "Login page (task t-",
        "): ready",
        "- requeues a task: for ",
        long.as_str(),
    ] {
        assert!(state.contains(told), "{told} is not in {state}");
    }
    let id = &state[state.find("(task t-").unwrap() + 6..];
    let id = &id[..id.find(' ').unwrap()];
    t.repo.call(
        "task.set",
        &json!({ "project": "p", "id": id, "status": "done" }),
    );
    t.say("compact now");
    let state = t.state();
    assert!(!state.contains("Login page (task"), "it is done: {state}");
    assert!(state.contains("Nothing from this conversation is unfinished"));
}

#[test]
fn grants_end_with_the_context_and_are_named_once() {
    let t = Talk::new("claude", &json!({}));
    for grant in [
        json!({ "kind": "dispatch", "minutes": 60, "conversation": t.id }),
        json!({ "kind": "split", "minutes": 60 }),
    ] {
        t.repo.call("overseer.grant", &grant);
    }
    let first = t.say("compact now");
    let told = "[notice] The Overseer will ask you again before it starts a run.";
    assert!(text(&first).contains(told), "{}", text(&first));
    let state = t.state();
    assert!(!state.contains("- starts a run"), "it ended: {state}");
    assert!(state.contains("- splits, creates or edits a task: for "));
    let grants = t.repo.call("overseer.grants", &json!({}))["grants"].clone();
    assert!(grants.get("dispatch").is_none(), "{grants}");
    assert!(grants.get("split").is_some(), "a standing one stays");
    assert_eq!(notices(&t.say("compact now")), 1, "said once");
}

#[test]
fn what_an_agent_did_not_hear_after_compacting_comes_with_the_next_turn() {
    let deaf = json!([{ "contains": "go deaf", "steps": [{ "compact": "deaf" }] }]);
    let t = Talk::new("claude", &json!({ "echoPrompt": true, "when": deaf }));
    t.say("go deaf");
    t.now(&json!({ "echoPrompt": true }));
    let said = text(&t.say("and now?"));
    let prompt = said.rsplit("[assistant] prompt: ").next().unwrap();
    assert!(
        prompt.starts_with("[Dispatch] Your context was"),
        "{prompt}"
    );
    assert!(prompt.contains("You are this machine's Dispatch Overseer"));
    assert!(
        prompt.contains("Your person now says:\nand now?"),
        "{prompt}"
    );
    let said = text(&t.say("once more"));
    assert!(said.contains("prompt: once more"), "only once: {said}");
}

/// A conversation too long for its messages to be told again whole.
fn long_talk(more: &Value) -> Talk {
    let t = Talk::new("claude", more);
    t.say(&format!("Call it Heron. {}", "a".repeat(15_000)));
    t.say(&format!("Ship on Tuesday. {}", "b".repeat(15_000)));
    t
}

#[test]
fn a_session_that_is_gone_is_replaced_from_a_written_summary() {
    let t = long_talk(&json!({}));
    let grant = json!({ "kind": "dispatch", "minutes": 60, "conversation": t.id });
    t.repo.call("overseer.grant", &grant);
    t.now(
        &json!({ "echoPrompt": true, "lostSession": true, "cost": 0.01, "grades": [
        { "contains": "Call it Heron.", "raw": "THE SUMMARY" }] }),
    );
    t.restart();
    let got = t.say("go on");
    let said = text(&got);
    assert_eq!(got["conversation"]["generation"], 2, "{said}");
    assert!(
        !said.contains("[error]"),
        "the person sees no failure: {said}"
    );
    assert_eq!(said.matches("[user] go on").count(), 1, "{said}");
    assert_eq!(notices(&got), 1, "only of the grant: {said}");
    let prompt = said.rsplit("[assistant] prompt: ").next().unwrap();
    let at = |words: &str| {
        prompt
            .find(words)
            .unwrap_or_else(|| panic!("{words}: {prompt}"))
    };
    let order = [
        at("You are this machine's Dispatch Overseer"),
        at("you take its place"),
        at("THE SUMMARY"),
        at("Grants in force: none"),
        at("): Ship on Tuesday. bbb"),
        at("Your person now says:\ngo on"),
    ];
    assert!(order.is_sorted(), "{order:?}");
    assert!(!prompt.contains("aaaa"), "never a clipped line: {prompt}");
    let log = t.repo.session.log();
    assert!(log.contains("session 2 takes over, from a summary: No conversation"));
}

#[test]
fn a_compaction_that_failed_has_the_next_turn_start_a_new_session() {
    let failed = json!([{ "contains": "too full", "steps": [{ "compact": "failed" }] }]);
    let t = long_talk(&json!({ "echoPrompt": true, "when": failed }));
    assert_eq!(t.say("too full")["conversation"]["generation"], 1);
    // No summary is scripted: it goes on without one, and says so.
    let got = t.say("go on");
    assert_eq!(got["conversation"]["generation"], 2);
    let said = text(&got);
    assert!(said.contains("No summary of what came before"), "{said}");
    assert!(!said.contains("[error]"), "{said}");
}

#[test]
fn a_new_session_that_cannot_go_on_either_says_so_and_stops() {
    let t = Talk::new("claude", &json!({ "fail": "Prompt is too long" }));
    let said = text(&t.say("hello"));
    assert_eq!(
        said.matches("[error] The Overseer's turn failed: Prompt is too long")
            .count(),
        1,
        "{said}"
    );
}

#[test]
fn a_message_given_again_does_not_cover_more_than_one_messages_actions() {
    let make = |n: u32| {
        json!({ "mcp": "overseer_create_task",
            "arguments": { "project": "p", "title": format!("Part {n}") } })
    };
    let t = Talk::new("claude", &json!({}));
    t.say("hello");
    let steps: Vec<Value> = (0..6).map(make).collect();
    // It makes six, cannot go on, and the session after it makes six more.
    t.now(&json!({ "work": steps, "fail": "Prompt is too long" }));
    let got = t.say("make the parts");
    assert_eq!(got["conversation"]["generation"], 2, "{}", text(&got));
    let actions = t.repo.call("overseer.actions", &json!({}));
    let all = actions["actions"].as_array().unwrap();
    let asked = all
        .iter()
        .filter(|a| a["consent"].as_str().unwrap().starts_with("asked"))
        .count();
    assert_eq!((all.len(), asked), (12, 10), "{actions}");
}

#[test]
fn a_codex_thread_that_is_gone_is_replaced_from_a_summary_no_tool_had_a_part_in() {
    for (tool, told) in [
        (false, "THE SUMMARY"),
        (true, "No summary of what came before"),
    ] {
        let t = Talk::new("codex", &json!({}));
        t.say(&format!("Call it Heron. {}", "a".repeat(15_000)));
        t.say(&format!("Ship on Tuesday. {}", "b".repeat(15_000)));
        let mut items = vec![json!({ "type": "agent_message", "text": "THE SUMMARY" })];
        if tool {
            items.insert(0, json!({ "type": "command_execution" }));
        }
        t.heard("turn");
        t.now(&json!({ "lostSession": true, "summary": items }));
        let got = t.say("go on");
        assert_eq!(got["conversation"]["generation"], 2, "{}", text(&got));
        assert!(!text(&got).contains("[error]"), "{}", text(&got));
        let turn = t.heard("turn").remove(0);
        assert!(turn.contains(told), "{turn}");
        assert!(turn.ends_with("Your person now says:\ngo on"), "{turn}");
    }
}

#[test]
fn a_full_codex_thread_is_compacted_and_told_before_its_next_turn() {
    let t = Talk::new("codex", &json!({ "calls": [160_000], "window": 200_000 }));
    let first = t.say("hello");
    t.heard("turn");
    t.now(&json!({ "calls": [9_000], "window": 200_000 }));
    let second = t.say("and now?");
    let c = &second["conversation"];
    assert_eq!(c["agentSession"], first["conversation"]["agentSession"]);
    assert_eq!(
        (&c["generation"], &c["compactions"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(notices(&second), 0);
    let raw = std::fs::read_to_string(&t.heard).unwrap();
    let events: Vec<Value> = raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(events.len(), 2, "{raw}");
    assert_eq!(events[0]["event"], "inject", "before the turn");
    let told = events[0]["text"].as_str().unwrap();
    assert!(told.contains("You are this machine's Dispatch Overseer"));
    assert!(told.contains("Person (1): hello"), "{told}");
    assert_eq!(events[1]["text"], "and now?");
    // One Codex does by itself, inside a turn.
    t.heard("turn");
    let third = t.say("compact now");
    assert_eq!(third["conversation"]["compactions"], 2);
    assert!(t.heard("steer")[0].contains("): compact now"));
}
