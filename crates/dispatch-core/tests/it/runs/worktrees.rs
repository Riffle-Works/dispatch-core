//! A run's worktree after it lands, by `worktrees.*`: removed, kept when it
//! has uncommitted work or the setting is `never`; `worktrees.usage` and
//! `worktrees.clean` through a real core; and resting runs whose task is set
//! done.

use std::path::Path;

use serde_json::{Value, json};

use super::{Repo, git};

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

/// Start a run of a new task that writes `file`; its task and run, once ready.
fn ready(repo: &Repo, file: &str) -> (String, String) {
    let task = repo.task(&format!("Add {file}"), &["src/**"]);
    let script = json!({ "work": [{ "say": "Adding it." },
        { "write": format!("src/{file}"), "content": "x\n" }, { "commit": format!("Add {file}") }] });
    let id = repo.start(
        &task,
        "claude",
        &script,
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "ready");
    (task, id)
}

fn worktree_of(repo: &Repo, id: &str) -> String {
    let run = repo.run(id);
    std::fs::canonicalize(run["worktree"]["path"].as_str().unwrap())
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn set_done(repo: &Repo, task: &str) {
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": task, "status": "done" }),
    );
}

#[test]
fn a_done_tasks_runs_are_cleaned_and_an_unmerged_branch_keeps_its_commits() {
    let repo = Repo::new("");
    let (merged_task, merged) = ready(&repo, "a.txt");
    let (open_task, open) = ready(&repo, "b.txt");
    let (merged_wt, open_wt) = (worktree_of(&repo, &merged), worktree_of(&repo, &open));
    // The person merges one branch by hand.
    let branch = repo.run(&merged)["worktree"]["branch"]
        .as_str()
        .unwrap()
        .to_owned();
    git(
        &repo.dir,
        &["merge", "-q", "--no-ff", "-m", "merge", &branch],
    );
    git(&repo.dir, &["push", "-q", "origin", "main"]);
    set_done(&repo, &merged_task);
    set_done(&repo, &open_task);
    for id in [&merged, &open] {
        repo.wait_state(id, "stopped");
    }
    let done = repo.call("worktrees.clean", &json!({}));
    let item = |wt: &str| {
        done["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["path"] == wt)
            .cloned()
            .unwrap_or_else(|| panic!("{done}"))
    };
    assert_eq!(item(&merged_wt)["action"], "remove", "{done}");
    assert_eq!(item(&open_wt)["action"], "remove", "{done}");
    assert_eq!(item(&open_wt)["flagged"], false, "{done}");
    assert!(!Path::new(&merged_wt).exists());
    assert!(!Path::new(&open_wt).exists());
    // The unmerged branch stays, with the run's commit on it.
    let open_branch = repo.run(&open)["worktree"]["branch"]
        .as_str()
        .unwrap()
        .to_owned();
    let files = git(
        &repo.dir,
        &["show", "--name-only", "--format=", &open_branch],
    );
    assert!(files.contains("src/b.txt"), "{files}");
    let gone = git(&repo.dir, &["branch", "--list", &branch]);
    assert_eq!(gone.trim(), "", "the merged branch goes");
}

#[test]
fn setting_a_task_done_stops_its_resting_run_but_not_a_working_one() {
    let repo = Repo::new("");
    let busy_task = repo.task("Take a while", &["src/**"]);
    let busy = repo.start(
        &busy_task,
        "claude",
        &json!({ "work": [{ "say": "Working on it." }, { "sleepMs": 60_000 }] }),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&busy, "working");
    let (resting_task, resting) = ready(&repo, "a.txt");
    // Events are handled in order: once the resting run stops, the busy
    // task's change was seen too.
    set_done(&repo, &busy_task);
    set_done(&repo, &resting_task);
    let stopped = repo.wait_state(&resting, "stopped");
    assert_eq!(stopped["reason"], runner::rest::TASK_DONE);
    assert_eq!(repo.run(&busy)["state"], "working");
    assert!(
        repo.log_text(&resting)
            .contains("run stopped: its task was set done")
    );
}

#[test]
fn a_set_folder_takes_new_runs_worktrees_and_cleaning_finds_them() {
    let repo = Repo::new("");
    let shown = repo.call("worktrees.settings", &json!({}));
    assert!(
        shown["defaultFolder"]
            .as_str()
            .unwrap()
            .ends_with("worktrees")
    );
    assert!(shown.get("folder").is_none(), "{shown}");
    let elsewhere = tempfile::tempdir().unwrap();
    let folder = std::fs::canonicalize(elsewhere.path()).unwrap();
    let set = repo.call(
        "worktrees.configure",
        &json!({ "folder": folder.to_string_lossy() }),
    );
    assert_eq!(set["folder"], folder.to_string_lossy().as_ref());
    let (task, id) = ready(&repo, "c.txt");
    let wt = worktree_of(&repo, &id);
    assert!(Path::new(&wt).starts_with(&folder), "{wt}");
    set_done(&repo, &task);
    repo.wait_state(&id, "stopped");
    let done = repo.call("worktrees.clean", &json!({}));
    let it = done["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["path"] == wt.as_str())
        .cloned()
        .unwrap_or_else(|| panic!("{done}"));
    assert_eq!(
        (it["origin"].as_str(), it["action"].as_str()),
        (Some("run"), Some("remove")),
        "{done}"
    );
    assert!(!Path::new(&wt).exists());
    let reset = repo.call("worktrees.configure", &json!({ "folder": "" }));
    assert!(reset.get("folder").is_none(), "{reset}");
}
