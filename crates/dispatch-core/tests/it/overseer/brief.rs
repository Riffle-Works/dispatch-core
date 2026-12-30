//! The morning brief over real runs: pull requests opened on GitHub, one
//! merged there, one run that failed; and what the Overseer's agent hears.

use serde_json::json;

use super::first::fail_a_run;
use super::talk::{open, say, text};
use crate::runs::{FAKE, Repo};

#[test]
fn a_brief_tells_the_night_and_the_overseer_hears_only_keys() {
    let repo = Repo::with_github(&format!(
        "landing:\n  pollSeconds: 1\nrunner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    ));
    let id = open(
        &repo,
        &json!({ "echoPrompt": true, "work": [{ "say": "noted" }] }),
    );
    // Nobody wakes the agent here: every turn below is the person's.
    let none = repo.call("overseer.brief.now", &json!({}));
    assert!(none["brief"].is_null(), "nothing to say: {none}");

    let pull = |title: &str| {
        let task = repo.task(title, &[]);
        let script = json!({ "work": [
            { "write": format!("{task}.txt"), "content": "a\n" }, { "commit": "Add it" },
        ] });
        let run = repo.start(
            &task,
            "claude",
            &script,
            &json!({ "mode": "bypassPermissions" }),
        );
        repo.wait_state(&run, "pr-open");
        run
    };
    let merged = pull("Cache images");
    repo.gh().merge(1);
    repo.wait_state(&merged, "landed");
    pull("Retry failed webhooks");
    fail_a_run(&repo, "Paginate orders");

    let b = repo.call("overseer.brief.now", &json!({}))["brief"].clone();
    // How far back it says it looks depends on the hour the test runs.
    let headline = b["headline"].as_str().unwrap();
    assert!(
        headline.starts_with("1 PR needs you, 1 run failed, and 1 merged "),
        "{b:#}"
    );
    let names: Vec<_> = b["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["title"].as_str().unwrap(),
                s["entries"][0]["title"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("Needs you", "Retry failed webhooks"),
            ("Failed", "Paginate orders"),
            ("Merged", "Cache images"),
        ]
    );
    // What needs its person is what `overseer.answer` takes.
    assert_eq!(b["sections"][0]["entries"][0]["pr"], 2);
    assert!(b["sections"][0]["entries"][0]["item"].is_string());

    let log = text(&say(&repo, &id, "merge the first one"));
    assert!(log.contains("[brief] 1 PR needs you"), "{log}");
    let heard = log
        .lines()
        .find(|l| l.contains("shown the morning brief"))
        .unwrap_or_else(|| panic!("the agent heard of it: {log}"));
    assert!(heard.contains("(pull request #2)"), "{heard}");
    assert!(!heard.contains("webhooks"), "no title: {heard}");
}

/// `--on` names a machine for most commands; here it is the brief's switch.
#[test]
fn the_brief_is_turned_off_and_on_from_a_terminal() {
    let s = crate::common::Session::new();
    let off = s.run_json(&["overseer", "brief", "set", "--on", "false"]);
    assert_eq!(off["on"], false, "{off}");
    assert!(off["nextAtMs"].is_null(), "{off}");
    let on = s.run_json(&["overseer", "brief", "set", "--on=true"]);
    assert_eq!(on["on"], true, "{on}");
    let to = s.run_json(&["overseer", "brief", "set", "--on", "true", "--at", "07:30"]);
    assert_eq!((&to["on"], &to["at"]), (&true.into(), &"07:30".into()));
}
