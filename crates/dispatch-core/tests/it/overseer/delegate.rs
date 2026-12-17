//! The Main Overseer and project Overseers: Main gives a project's work to
//! its Overseer with `overseer_ask`, and each side shows the exchange.

use serde_json::{Value, json};

use super::talk::{open, say, text, wait_quiet};
use crate::runs::{Repo, git};

fn by_project(repo: &Repo, project: &str) -> Value {
    let list = repo.call("overseer.conversations", &json!({ "project": project }));
    list["conversations"][0].clone()
}

#[test]
fn main_asks_a_repos_project_and_a_monorepo_folders_project_and_hears_both() {
    let repo = Repo::new("");
    let web = repo.dir.join("apps/web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.ts"), "x\n").unwrap();
    git(&repo.dir, &["add", "-A"]);
    git(&repo.dir, &["commit", "-q", "-m", "web"]);
    let web_id = repo
        .session
        .run_json(&["project", "add", web.to_str().unwrap(), "--name", "web"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let p_id = repo.call("project.list", &json!({}))["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "p")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let main = open(
        &repo,
        &json!({ "echoPrompt": true, "when": [
            { "contains": "[From your person's Main Overseer] check p", "steps": [{ "say": "p is fine." }] },
            { "contains": "[From your person's Main Overseer] check web", "steps": [{ "say": "web is fine." }] },
            { "contains": "check both", "steps": [
                { "mcp": "overseer_ask", "arguments": { "project": "p", "text": "check p" } },
                { "mcp": "overseer_ask", "arguments": { "project": "web", "text": "check web", "wait": false } },
            ] },
        ], "work": [{ "say": "ok" }] }),
    );
    let first = say(&repo, &main, "check both");
    let log = text(&first);
    assert!(
        log.contains("Main Overseer"),
        "Main is told what it is: {log}"
    );
    assert!(
        log.contains(r#""reply":"p is fine.""#),
        "held for p's reply: {log}"
    );

    // Each project got its own conversation, about it, with Main's words.
    let p_conv = by_project(&repo, &p_id);
    let web_conv = by_project(&repo, &web_id);
    assert_eq!(p_conv["project"], p_id.as_str());
    let web_t = wait_quiet(&repo, web_conv["id"].as_str().unwrap());
    let web_log = text(&web_t);
    assert!(
        web_log.contains("Overseer of one project only")
            && web_log.contains(r#"as "web""#)
            && web_log.contains("folder apps/web"),
        "a monorepo folder's Overseer knows where it is: {web_log}"
    );
    let ask = web_t["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["role"] == "ask")
        .unwrap();
    assert_eq!(ask["text"], "check web");
    assert_eq!(ask["refs"]["conversation"], main.as_str());
    assert_eq!(
        ask["refs"]["consent"], true,
        "Main asked on its person's words"
    );

    // Web's reply comes back to Main on its own, and Main hears it.
    crate::common::wait_for(|| {
        let t = repo.call("overseer.conversation", &json!({ "conversation": main }));
        t["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["role"] == "answer" && l["text"] == "web is fine.")
    });
    let t = wait_quiet(&repo, &main);
    let lines = t["lines"].as_array().unwrap();
    let asks: Vec<&Value> = lines.iter().filter(|l| l["role"] == "ask").collect();
    assert_eq!(asks.len(), 2, "{t:#}");
    assert_eq!(asks[1]["refs"]["project"], web_id.as_str());
    let answers: Vec<&Value> = lines.iter().filter(|l| l["role"] == "answer").collect();
    assert_eq!(answers.len(), 2, "both replies show in Main: {t:#}");
    assert!(answers.iter().all(|a| a["delivered"] == true), "{t:#}");
    assert!(
        text(&t).contains("[Reply from the manager of the workspace"),
        "{}",
        text(&t)
    );
}
