//! Runs scoped to a project: `run.list --project`, and what a project's
//! first run says when it has no `.dispatch/config.yml`.

use serde_json::json;

use super::{Repo, git};

fn ids(list: &serde_json::Value) -> Vec<String> {
    list["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn run_list_takes_a_project() {
    let repo = Repo::new("landing:\n  local: true\n");
    let other = tempfile::tempdir().unwrap();
    repo.session.run_json(&[
        "project",
        "add",
        other.path().to_str().unwrap(),
        "--name",
        "q",
    ]);
    let task = repo.task("Do it", &[]);
    let run = repo.start(&task, "claude", &json!({ "work": [] }), &json!({}));

    let all = json!({ "all": true });
    assert_eq!(
        ids(&repo.call("run.list", &all)),
        std::slice::from_ref(&run)
    );
    let in_p = json!({ "all": true, "project": "p" });
    assert_eq!(
        ids(&repo.call("run.list", &in_p)),
        std::slice::from_ref(&run)
    );
    let in_q = json!({ "all": true, "project": "q" });
    assert_eq!(ids(&repo.call("run.list", &in_q)), Vec::<String>::new());
    // By folder too, and from the CLI.
    let listed = repo.session.run_json(&[
        "run",
        "list",
        "--all",
        "--project",
        repo.dir.to_str().unwrap(),
    ]);
    assert_eq!(ids(&listed), [run]);
    let refused = repo.refused("run.list", &json!({ "project": "nope" }));
    assert!(refused.contains("no project `nope`"), "{refused}");
}

#[test]
fn a_projects_first_run_without_a_config_says_how_to_add_one() {
    let repo = Repo::new("");
    std::fs::remove_file(repo.dir.join(".dispatch/config.yml")).unwrap();
    git(&repo.dir, &["commit", "-qam", "no config"]);
    let first = repo.task("First", &[]);
    let script = std::env::temp_dir().join(format!("scope-{}.json", std::process::id()));
    std::fs::write(&script, json!({ "work": [] }).to_string()).unwrap();
    let start = |task: &str| {
        repo.call(
            "run.start",
            &json!({ "project": "p", "task": task, "agent": "claude", "program": super::FAKE,
                     "env": { "DISPATCH_FAKE_SCRIPT": script } }),
        )
    };
    let started = start(&first);
    let notice = started["notice"].as_str().unwrap_or_default();
    assert!(notice.contains("no checks"), "{started:#}");
    assert!(notice.contains("verifySteps:"), "{started:#}");

    let second = repo.task("Second", &[]);
    let again = start(&second);
    assert!(
        again.get("notice").is_none(),
        "only the first run: {again:#}"
    );
}
