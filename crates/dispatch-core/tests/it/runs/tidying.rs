//! A run in auto mode removes its own `node_modules` link and commits without
//! asking anyone, though Claude Code asks about the link; the same command
//! reaching outside the worktree asks a person.

use std::path::Path;

use serde_json::json;

use super::Repo;

#[test]
fn a_run_in_auto_mode_removes_its_own_link_unasked_and_asks_for_one_outside() {
    let repo = Repo::new("");
    let away = repo.session.home.path().join("main-modules");
    std::fs::create_dir_all(away.join("left-pad")).unwrap();
    let link = format!("mkdir web && ln -s '{}' web/node_modules", away.display());
    let tidy = "rm web/node_modules && git add -A && git status --short";
    let reach = format!("rm -rf '{}'", away.display());
    let task = repo.task("Tidy up", &[]);
    let script = json!({ "work": [
        { "tool": "Bash", "input": { "command": link } },
        { "write": "a.txt", "content": "a" },
        { "tool": "Bash", "input": { "command": tidy }, "ask": true },
        { "tool": "Bash", "input": { "command": reach }, "ask": true },
        { "commit": "Add a" },
    ] });
    let id = repo.start(&task, "claude", &script, &json!({ "mode": "auto" }));
    let gate = repo.wait_gate(&id);
    let asked = repo.call("gate.get", &json!({ "gate": gate }));
    assert_eq!(
        asked["gate"]["data"]["input"]["command"],
        reach.as_str(),
        "{asked:#}"
    );
    let run = repo.run(&id);
    let wt = Path::new(run["worktree"]["path"].as_str().unwrap());
    assert!(wt.join("web").is_dir());
    assert!(
        wt.join("web/node_modules").symlink_metadata().is_err(),
        "the link is gone, unasked"
    );
    repo.call("gate.answer", &json!({ "gate": gate, "choice": "deny" }));
    repo.wait_state(&id, "ready");
    assert!(away.join("left-pad").is_dir());
    let asks = repo.log_text(&id).matches("asked a person").count();
    assert_eq!(asks, 1);
}
