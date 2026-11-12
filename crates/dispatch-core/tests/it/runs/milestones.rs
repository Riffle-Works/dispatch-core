//! Steps 16 and 17: a plan becomes a milestone and tasks. Each child's
//! pull request goes into the milestone's branch and the milestone gets one
//! pull request into main once its children are in (`milestone.prs:
//! branch`), or each goes straight into main (`main`); with no GitHub and
//! `landing.local`, they merge here.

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

const POLL: &str = "landing:\n  pollSeconds: 1\n";

/// Dispatch a child and wait for its pull request.
fn open_child(repo: &Repo, task: &str, path: &str) -> Value {
    let id = repo.start(
        task,
        "claude",
        &writes(path),
        &json!({ "mode": "bypassPermissions" }),
    );
    repo.wait_state(&id, "pr-open")
}

/// Merge a run's pull request on the fake GitHub and wait for it to land.
fn merge_on_github(repo: &Repo, run: &Value) -> Value {
    repo.gh().merge(run["pr"]["number"].as_u64().unwrap());
    repo.wait_state(run["id"].as_str().unwrap(), "landed")
}

fn apply(repo: &Repo) -> (String, String, String) {
    let applied = repo.call("plan.apply", &json!({ "project": "p", "proposal": plan() }));
    (
        applied["milestone"].as_str().unwrap().to_owned(),
        applied["tasks"][0].as_str().unwrap().to_owned(),
        applied["tasks"][1].as_str().unwrap().to_owned(),
    )
}

#[test]
fn a_milestones_children_open_pull_requests_into_its_branch_then_it_opens_one_into_main() {
    let repo = Repo::with_github(POLL);
    let refused = repo.refused(
        "plan.apply",
        &json!({ "project": "p", "proposal": { "tasks": [{ "title": "x" }] } }),
    );
    assert!(refused.contains("acceptanceCriteria"), "{refused}");
    let (m, design, build) = apply(&repo);
    assert_eq!(repo.task_view(&m)["fields"]["kind"], "milestone");
    let b = repo.task_view(&build);
    assert_eq!(b["fields"]["parent"], m.as_str());
    assert_eq!(b["fields"]["blockedBy"], json!([design]));
    assert!(
        b["fields"]["body"]
            .as_str()
            .unwrap()
            .contains("- Tests pass")
    );

    let branch = format!("milestone/{m}");
    let first = open_child(&repo, &design, "design.md");
    assert_eq!(first["worktree"]["base"], branch.as_str());
    assert_eq!(first["pr"]["base"], branch.as_str());
    assert_eq!(repo.gh().pull(1).unwrap().base, branch);
    assert!(
        !git(&repo.origin, &["rev-parse", &branch]).is_empty(),
        "the milestone's branch is on the remote"
    );
    merge_on_github(&repo, &first);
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

    let second = open_child(&repo, &build, "src/widget.rs");
    assert_eq!(second["pr"]["base"], branch.as_str());
    merge_on_github(&repo, &second);
    // The last child in: the milestone opens its own pull request into main.
    repo.wait_run(second["id"].as_str().unwrap(), |_| {
        repo.gh().state().pulls.iter().any(|p| p.head == branch)
    });
    let theirs = repo
        .gh()
        .state()
        .pulls
        .iter()
        .find(|p| p.head == branch)
        .cloned()
        .unwrap();
    assert_eq!(theirs.base, "main");
    assert!(
        theirs
            .title
            .starts_with(&format!("Milestone {m}: Ship the widget")),
        "{}",
        theirs.title
    );
    let t = repo.task_view(&m);
    assert_eq!(t["fields"]["status"], "review");
    assert_eq!(t["fields"]["pullRequest"]["number"], theirs.number);
    let again = repo.call("milestone.land", &json!({ "project": "p", "milestone": m }));
    assert_eq!(again["pr"], theirs.number, "one pull request, not two");
    repo.gh().merge(theirs.number);
    repo.wait_run(second["id"].as_str().unwrap(), |_| {
        repo.task_view(&m)["fields"]["status"] == "landed"
    });
}

#[test]
fn with_milestone_prs_main_each_child_goes_straight_into_main() {
    let repo = Repo::with_github(&format!("milestone:\n  prs: main\n{POLL}"));
    let (m, design, build) = apply(&repo);
    let first = open_child(&repo, &design, "design.md");
    assert_eq!(first["worktree"]["base"], "main");
    assert_eq!(first["pr"]["base"], "main");
    merge_on_github(&repo, &first);
    assert_eq!(
        repo.task_view(&m)["fields"]["status"],
        "ready",
        "one child is not all"
    );
    let second = open_child(&repo, &build, "src/widget.rs");
    merge_on_github(&repo, &second);
    repo.wait_run(second["id"].as_str().unwrap(), |_| {
        repo.task_view(&m)["fields"]["status"] == "landed"
    });
    assert!(
        !repo
            .gh()
            .state()
            .pulls
            .iter()
            .any(|p| p.head.starts_with("milestone/"))
    );
}

#[test]
fn with_no_github_and_landing_local_a_milestone_merges_here_as_one_merge() {
    let repo = Repo::new("landing:\n  local: true\n");
    let (m, design, build) = apply(&repo);
    let branch = format!("milestone/{m}");
    for (task, path) in [(&design, "design.md"), (&build, "src/widget.rs")] {
        let id = repo.start(
            task,
            "claude",
            &writes(path),
            &json!({ "mode": "bypassPermissions" }),
        );
        repo.wait_state(&id, "ready");
        repo.call("run.merge", &json!({ "run": id }));
        repo.wait_state(&id, "landed");
    }
    assert_eq!(
        git(&repo.dir, &["show", &format!("{branch}:design.md")]),
        "x"
    );
    assert_eq!(
        git(&repo.dir, &["log", "--format=%s", "main"]),
        "first",
        "main is untouched"
    );
    let landed = repo.call("milestone.land", &json!({ "project": "p", "milestone": m }));
    let sha = landed["landed"].as_str().unwrap();
    assert_eq!(git(&repo.dir, &["rev-parse", "main"]), sha);
    let parents = git(&repo.dir, &["log", "-1", "--format=%P", "main"]);
    assert_eq!(parents.split(' ').count(), 2, "one merge commit: {parents}");
    assert_eq!(git(&repo.dir, &["show", "main:src/widget.rs"]), "x");
    assert_eq!(
        git(&repo.dir, &["branch", "--list", &branch]),
        "",
        "the branch is gone"
    );
    assert_eq!(repo.task_view(&m)["fields"]["status"], "landed");
}
