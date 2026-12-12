//! A run's worktree after it lands, by `worktrees.*`: removed, kept when it
//! has uncommitted work or the setting is `never`; and `worktrees.usage` and
//! `worktrees.clean` through a real core.

use std::path::Path;

use serde_json::{Value, json};

use super::Repo;

const CONFIG: &str = "landing:\n  pollSeconds: 1\n";

fn writes_a() -> Value {
    json!({ "work": [{ "say": "Added src/a.txt." },
                     { "write": "src/a.txt", "content": "a\n" }, { "commit": "Add a" }] })
}

/// Start a run that opens a pull request; its id and worktree.
fn opened(repo: &Repo) -> (String, String) {
    let task = repo.task("Add a", &["src/**"]);
    let id = repo.start(
        &task,
        "claude",
        &writes_a(),
        &json!({ "mode": "bypassPermissions" }),
    );
    let open = repo.wait_state(&id, "pr-open");
    // As git lists it: links resolved (`/tmp` is `/private/tmp` on macOS).
    let wt = std::fs::canonicalize(open["worktree"]["path"].as_str().unwrap())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    (id, wt)
}

#[test]
fn a_landed_run_with_uncommitted_work_keeps_its_worktree() {
    let repo = Repo::with_github(CONFIG);
    let (id, wt) = opened(&repo);
    std::fs::write(Path::new(&wt).join("notes.txt"), "left\n").unwrap();
    repo.gh().merge(1);
    repo.wait_state(&id, "landed");
    crate::common::wait_for(|| {
        repo.log_text(&id)
            .contains("worktree kept: it has uncommitted changes")
    });
    assert!(Path::new(&wt).join("notes.txt").exists());
}

#[test]
fn never_keeps_a_landed_runs_worktree() {
    let repo = Repo::with_github(CONFIG);
    let set = repo.call("worktrees.configure", &json!({ "cleanup": "never" }));
    assert_eq!(set["cleanup"], "never");
    assert_eq!(
        repo.call("worktrees.settings", &json!({}))["cleanup"],
        "never"
    );
    let (id, wt) = opened(&repo);
    repo.gh().merge(1);
    repo.wait_state(&id, "landed");
    crate::common::wait_for(|| repo.log_text(&id).contains("`worktrees.cleanup` is never"));
    assert!(Path::new(&wt).exists());
}

#[test]
fn usage_and_a_dry_run_see_a_live_runs_worktree_and_leave_it() {
    let repo = Repo::with_github(CONFIG);
    let (id, wt) = opened(&repo);
    let usage = repo.call("worktrees.usage", &json!({}));
    let mine = usage["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["path"] == wt.as_str())
        .unwrap_or_else(|| panic!("{usage}"));
    assert_eq!(
        (mine["origin"].as_str(), mine["run"].as_str()),
        (Some("run"), Some(id.as_str()))
    );
    assert!(mine["bytes"].as_u64().unwrap() > 0);
    let kinds: Vec<_> = usage["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["kind"].clone())
        .collect();
    assert_eq!(kinds, ["run", "project", "build"]);
    let dry = repo.call("worktrees.clean", &json!({ "dryRun": true }));
    let item = dry["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == wt.as_str())
        .unwrap();
    assert_eq!(
        (item["action"].as_str(), item["why"].as_str()),
        (Some("keep"), Some("its run is live"))
    );
    assert!(Path::new(&wt).exists());
}
