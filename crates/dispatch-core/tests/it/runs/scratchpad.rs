//! A run's agent writes in the scratchpad Claude Code names to its hook
//! without asking anyone; with no scratchpad named, the same write outside
//! the worktree asks a person.

use std::path::Path;

use serde_json::json;

use super::Repo;

#[test]
fn a_write_in_the_scratchpad_claude_code_reports_asks_no_one() {
    let repo = Repo::new("");
    let pad = repo
        .session
        .home
        .path()
        .join("claude")
        .join("s")
        .join("1")
        .join("scratchpad");
    std::fs::create_dir_all(&pad).unwrap();
    let notes = pad.join("notes.md");
    let write = json!({ "write": notes, "content": "a note\n" });
    let work = json!([write, { "write": "a.txt", "content": "a\n" }, { "commit": "Add a" }]);

    let task = repo.task("Take notes", &[]);
    let script = json!({ "scratchpadDir": pad, "work": work });
    let id = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&id, "ready");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "a note\n");
    let gates = repo.call("overseer.attention", &json!({}))["gates"].clone();
    assert_eq!(gates, json!([]), "nobody was asked");

    // Claude Code names no scratchpad: the folder is just outside.
    std::fs::remove_file(&notes).unwrap();
    let task = repo.task("Take notes again", &[]);
    let id = repo.start(&task, "claude", &json!({ "work": work }), &json!({}));
    let gate = repo.wait_gate(&id);
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    assert!(
        asked["gate"]["body"]
            .as_str()
            .unwrap_or_default()
            .contains("outside its worktree"),
        "{asked:#}"
    );
    assert!(
        !Path::new(&notes).exists(),
        "written before anyone answered"
    );
}
