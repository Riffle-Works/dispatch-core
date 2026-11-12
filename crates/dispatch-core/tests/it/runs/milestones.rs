//! Steps 16 and 17: a plan becomes a milestone and tasks; children land on
//! the milestone's branch, and the milestone lands on main as one merge.

use serde_json::{Value, json};

use super::{Repo, git};

fn plan() -> Value {
    json!({
        "milestone": { "title": "Ship the widget", "description": "Build the whole widget." },
        "tasks": [
            { "title": "Design the widget", "description": "Sketch the API.", "writes": ["design.md"],
              "acceptanceCriteria": ["API sketch reviewed"], "blockedByIndices": [], "priority": "high" },
            { "title": "Implement the widget", "description": "Write the code.", "writes": ["src/**"],
              "acceptanceCriteria": ["Tests pass"], "blockedByIndices": [0], "priority": "medium" },
        ],
    })
}

fn writes(path: &str) -> Value {
    json!({ "work": [{ "write": path, "content": "x\n" }, { "commit": format!("Write {path}") }] })
}

/// Dispatch a child and merge it once ready.
fn land_child(repo: &Repo, task: &str, path: &str) -> Value {
    let id = repo.start(
        task,
        "claude",
        &writes(path),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "ready");
    repo.call("run.merge", &json!({ "run": id }));
    repo.wait_state(&id, "landed")
}

#[test]
fn a_milestone_lands_its_children_on_its_branch_then_on_main_as_one_merge() {
    let repo = Repo::new("");
    let refused = repo.refused(
        "plan.apply",
        &json!({ "project": "p", "proposal": { "tasks": [{ "title": "x" }] } }),
    );
    assert!(refused.contains("acceptanceCriteria"), "{refused}");
    let applied = repo.call("plan.apply", &json!({ "project": "p", "proposal": plan() }));
    let m = applied["milestone"].as_str().unwrap().to_owned();
    let (design, build) = (
        applied["tasks"][0].as_str().unwrap().to_owned(),
        applied["tasks"][1].as_str().unwrap().to_owned(),
    );
    assert_eq!(repo.task_view(&m)["fields"]["kind"], "milestone");
    let b = repo.task_view(&build);
    assert_eq!(b["fields"]["parent"], m.as_str());
    assert_eq!(b["fields"]["blockedBy"], json!([design]));
    assert_eq!(b["fields"]["writes"], json!(["src/**"]));
    assert!(
        b["fields"]["body"]
            .as_str()
            .unwrap()
            .contains("- Tests pass")
    );

    let first = land_child(&repo, &design, "design.md");
    let branch = format!("milestone/{m}");
    assert_eq!(first["worktree"]["base"], branch.as_str());
    assert_eq!(
        git(&repo.origin, &["log", "-1", "--format=%s", &branch]),
        "Write design.md"
    );
    assert_eq!(
        git(&repo.origin, &["log", "--format=%s", "main"]),
        "first",
        "main is untouched"
    );

    let early = repo.refused("milestone.land", &json!({ "project": "p", "milestone": m }));
    assert!(
        early.contains(&format!("children not done: {build}")),
        "{early}"
    );
    let progress = repo.call(
        "milestone.progress",
        &json!({ "project": "p", "milestone": m }),
    );
    let kids = progress["children"].as_array().unwrap();
    let wave = |id: &str| kids.iter().find(|c| c["id"] == id).unwrap().clone();
    assert_eq!(
        (
            wave(&design)["wave"].clone(),
            wave(&design)["phase"].clone()
        ),
        (json!(0), json!("landed"))
    );
    assert_eq!(
        (wave(&build)["wave"].clone(), wave(&build)["phase"].clone()),
        (json!(1), json!("waiting"))
    );

    land_child(&repo, &build, "src/widget.rs");
    let landed = repo.call("milestone.land", &json!({ "project": "p", "milestone": m }));
    let sha = landed["landed"].as_str().unwrap();
    assert_eq!(git(&repo.origin, &["rev-parse", "main"]), sha);
    let parents = git(&repo.origin, &["log", "-1", "--format=%P", "main"]);
    assert_eq!(parents.split(' ').count(), 2, "one merge commit: {parents}");
    assert_eq!(git(&repo.origin, &["show", "main:src/widget.rs"]), "x");
    assert_eq!(
        git(&repo.origin, &["branch", "--list", &branch]),
        "",
        "the branch is gone"
    );
    assert_eq!(repo.task_view(&m)["fields"]["status"], "landed");
}
