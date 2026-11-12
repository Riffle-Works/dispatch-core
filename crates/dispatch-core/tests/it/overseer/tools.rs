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
