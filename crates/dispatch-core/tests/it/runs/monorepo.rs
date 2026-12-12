//! A project that is a folder inside its repo (a monorepo's `apps/web`):
//! its run's worktree is the whole repo, but the agent and the checks work
//! in the project's folder, and what it writes is named from there.

use serde_json::json;

use super::{FAKE, Repo, git};

#[test]
fn a_subfolder_projects_run_works_in_its_folder_of_the_worktree() {
    let repo = Repo::new("");
    let web = repo.dir.join("apps/web");
    std::fs::create_dir_all(web.join(".dispatch")).unwrap();
    std::fs::write(
        web.join(".dispatch/config.yml"),
        "verifySteps:\n  - name: has-b\n    command: test -f src/b.ts\n",
    )
    .unwrap();
    std::fs::write(
        repo.dir.join("pnpm-workspace.yaml"),
        "packages:\n  - 'apps/*'\n",
    )
    .unwrap();
    git(&repo.dir, &["add", "-A"]);
    git(&repo.dir, &["commit", "-q", "-m", "web"]);

    let ws = repo.call(
        "project.workspaces",
        &json!({ "path": web.to_str().unwrap() }),
    );
    assert_eq!(ws["subdir"], "apps/web", "{ws}");
    assert_eq!(ws["members"][0]["subdir"], "apps/web", "{ws}");
    assert!(
        ws["members"][0]["project"].is_null(),
        "not a project yet: {ws}"
    );

    let added = repo
        .session
        .run_json(&["project", "add", web.to_str().unwrap(), "--name", "web"]);
    assert_eq!(added["subdir"], "apps/web", "{added}");
    assert!(
        added["repo"].as_str().unwrap().ends_with("project"),
        "{added}"
    );
    let ws = repo.call(
        "project.workspaces",
        &json!({ "path": repo.dir.to_str().unwrap() }),
    );
    assert_eq!(ws["members"][0]["project"], added["id"], "{ws}");

    let task = repo.call(
        "task.create",
        &json!({ "project": "web", "title": "Add b", "writes": ["src/a.ts"],
                 "body": "## Description\n\nAdd b.\n" }),
    )["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = repo.session.home.path().join("script-web.json");
    let script =
        json!({ "work": [{ "write": "src/b.ts", "content": "b\n" }, { "commit": "Add b" }] });
    std::fs::write(&file, script.to_string()).unwrap();
    let id = repo.call(
        "run.start",
        &json!({ "project": "web", "task": task, "agent": "claude", "program": FAKE,
                 "mode": "bypassPermissions", "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let run = repo.wait_run(&id, |r| r["worktree"]["subdir"] == "apps/web");
    let wt = std::path::PathBuf::from(run["worktree"]["path"].as_str().unwrap());
    crate::common::wait_for(|| {
        let log = repo.log_text(&id);
        log.contains("passed has-b") || log.contains("failed has-b")
    });
    assert!(
        wt.join("apps/web/src/b.ts").exists() || !wt.exists(),
        "written in the subfolder"
    );
    assert!(
        repo.log_text(&id).contains("passed has-b"),
        "{}",
        repo.log_text(&id)
    );
    let t = repo.call("task.get", &json!({ "project": "web", "id": task }));
    let writes = t["fields"]["writes"].clone();
    assert!(
        writes.as_array().unwrap().iter().any(|w| w == "src/b.ts"),
        "named from the project's folder: {t}"
    );
}
