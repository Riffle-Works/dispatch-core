//! A run's agent that tries to save to its person's Claude memory is
//! refused on the spot and goes on: no one is asked, the run finishes.

use serde_json::json;

use super::Repo;

#[test]
fn a_claude_memory_write_is_refused_and_the_run_goes_on() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("claude-config");
    for (dir, set) in [
        (home.path().join(".claude"), ""),
        (config.clone(), config.to_str().unwrap()),
    ] {
        let repo = Repo::with_env(
            "",
            &[
                ("HOME", home.path().to_str().unwrap()),
                ("CLAUDE_CONFIG_DIR", set),
            ],
        );
        let note = dir.join("projects/-w-app/memory/note.md");
        let work = json!([
            { "write": "a.txt", "content": "a\n" },
            { "commit": "Add a" },
            { "write": note, "content": "a memory\n" },
        ]);
        let task = repo.task("Add a", &[]);
        let id = repo.start(&task, "claude", &json!({ "work": work }), &json!({}));
        repo.wait_state(&id, "ready");
        assert!(!note.exists(), "{note:?} was written");
        let gates = repo.call("overseer.attention", &json!({}))["gates"].clone();
        assert_eq!(gates, json!([]), "nobody was asked");
    }
}
