//! What the Overseer knows and may touch: this core's projects, its own
//! Dispatch tools, and code inside a project's folder, read only.

use serde_json::json;

use super::talk::{open, say, text};
use crate::runs::Repo;

#[test]
fn the_overseer_knows_this_cores_projects_without_asking_anyone() {
    let repo = Repo::new("");
    let id = open(
        &repo,
        &json!({ "echoPrompt": true,
                 "work": [{ "mcp": "overseer_projects", "arguments": {}, "ask": true }] }),
    );
    let log = text(&say(&repo, &id, "add offline mode"));
    let folder = repo.dir.canonicalize().unwrap();
    assert!(
        log.contains("- p (id p-")
            && log.contains(&format!(
                "folder {}; not shared with a team",
                folder.display()
            )),
        "a fresh session's prompt lists the projects: {log}"
    );
    assert!(log.contains("ask them which"), "{log}");
    assert!(
        log.contains(r#"overseer_projects said: {"projects":[{"id":"p-"#)
            && log.contains(r#""name":"p""#)
            && log.contains(r#""team":null"#),
        "{log}"
    );
    assert!(!log.contains("was refused"), "{log}");
    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "nobody was asked");
}

#[test]
fn commands_and_edits_are_refused_at_once_and_reads_stay_in_projects() {
    let repo = Repo::new("");
    let home = repo.session.home.path().canonicalize().unwrap();
    let project = repo.dir.canonicalize().unwrap();
    let near = home.join("project-other");
    std::fs::create_dir_all(&near).unwrap();
    std::fs::write(near.join("key"), "secret").unwrap();
    let bashed = project.join("bashed.txt");
    let written = project.join("written.txt");
    let id = open(
        &repo,
        &json!({ "work": [
            { "tool": "Bash", "input": { "command": format!("echo x > {}", bashed.display()) },
              "ask": true },
            { "write": written, "content": "x", "ask": true },
            { "tool": "Read", "input": { "file_path": project.join("README.md") }, "ask": true },
            { "tool": "Read", "input": { "file_path": near.join("key") }, "ask": true },
            { "say": "done" },
        ] }),
    );
    let log = text(&say(&repo, &id, "look at the code"));
    let refusal =
        "You work through your Dispatch tools; ask your person if you need something else.";
    for tool in ["Bash", "Write"] {
        assert!(
            log.contains(&format!("[system] {tool}: refused, {refusal}")),
            "{tool}: {log}"
        );
    }
    assert_eq!(
        log.matches(&format!("[error] {refusal}")).count(),
        3,
        "each refusal reaches the agent: {log}"
    );
    assert!(
        log.contains(&format!(
            "[error] {refusal} Read reads only inside your projects' folders, and {} is not in one.",
            near.join("key").display()
        )),
        "{log}"
    );
    assert_eq!(
        log.matches("Read: refused").count(),
        1,
        "the read inside the project was allowed: {log}"
    );
    assert!(log.contains("[assistant] done"), "it never stalled: {log}");
    assert!(
        !bashed.exists() && !written.exists(),
        "nothing ran or was written"
    );
    let attention = repo.call("overseer.attention", &json!({}));
    assert_eq!(attention["gates"], json!([]), "nobody was asked");
}
