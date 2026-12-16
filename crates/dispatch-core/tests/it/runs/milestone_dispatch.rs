//! `milestone.dispatch`: a milestone's tasks run wave by wave. The ready
//! ones start at once, the rest as their blockers land or are set done;
//! tasks with a live run are left alone, and `milestone.stop` ends it all.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{FAKE, Repo};

/// Four tasks: design, then build, then ship; docs on its own.
fn plan() -> Value {
    let task = |title: &str, after: &[usize]| {
        json!({ "title": title, "description": "Do it.", "acceptanceCriteria": ["done"],
                "blockedByIndices": after, "priority": "medium" })
    };
    json!({
        "milestone": { "title": "Ship the widget", "description": "All of it." },
        "tasks": [task("Design the widget", &[]), task("Build the widget", &[0]),
                  task("Ship the widget", &[1]), task("Write the docs", &[])],
    })
}

/// A core whose `claude` is the fake agent, writing one file per task.
fn repo(script_dir: &tempfile::TempDir) -> Repo {
    let file = |path: &str| json!([{ "write": path, "content": "x\n" }, { "commit": format!("Write {path}") }]);
    let script = json!({
        "when": [
            { "contains": "Design the widget", "steps": file("design.md") },
            { "contains": "Build the widget", "steps": file("build.md") },
            { "contains": "Ship the widget", "steps": file("ship.md") },
        ],
        "work": file("docs.md"),
    });
    let path = script_dir.path().join("script.json");
    std::fs::write(&path, script.to_string()).unwrap();
    let config = format!(
        "landing:\n  local: true\nrunner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    );
    Repo::with_env(&config, &[("DISPATCH_FAKE_SCRIPT", path.to_str().unwrap())])
}

fn apply(repo: &Repo) -> (String, Vec<String>) {
    let applied = repo.call("plan.apply", &json!({ "project": "p", "proposal": plan() }));
    let tasks = applied["tasks"].as_array().unwrap();
    (
        applied["milestone"].as_str().unwrap().to_owned(),
        tasks
            .iter()
            .map(|t| t.as_str().unwrap().to_owned())
            .collect(),
    )
}

/// The ids in a list of entries, sorted: children list in no set order.
fn ids(v: &Value) -> Vec<&str> {
    let mut ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

fn sorted(mut v: Vec<&str>) -> Vec<&str> {
    v.sort_unstable();
    v
}

/// The entry for `id` in a list of entries.
fn entry<'a>(v: &'a Value, id: &str) -> &'a Value {
    v.as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id)
        .unwrap()
}

/// The live run of `task`, once there is one.
fn wait_run_of(repo: &Repo, task: &str) -> String {
    let deadline = Instant::now() + Duration::from_mins(1);
    loop {
        let runs = repo.call("run.list", &json!({ "project": "p" }));
        if let Some(r) = runs["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["task"] == task)
        {
            return r["id"].as_str().unwrap().to_owned();
        }
        assert!(Instant::now() < deadline, "no run started on {task}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn runs_of(repo: &Repo, task: &str) -> usize {
    let runs = repo.call("run.list", &json!({ "project": "p", "all": true }));
    runs["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["task"] == task)
        .count()
}

fn progress(repo: &Repo, m: &str) -> Value {
    repo.call(
        "milestone.progress",
        &json!({ "project": "p", "milestone": m }),
    )
}

#[test]
fn a_dispatched_milestone_starts_its_first_wave_then_each_next_as_its_blockers_land() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir);
    let (m, t) = apply(&repo);
    let (design, build, ship, docs) = (&t[0], &t[1], &t[2], &t[3]);
    let out = repo.call(
        "milestone.dispatch",
        &json!({ "project": "p", "milestone": m, "mode": "bypassPermissions" }),
    );
    assert_eq!(ids(&out["started"]), sorted(vec![design, docs]));
    assert_eq!(ids(&out["queued"]), sorted(vec![build, ship]));
    let first = entry(&out["started"], design);
    assert_eq!(first["title"], "Design the widget");
    assert!(first["key"].as_str().is_some_and(|k| !k.is_empty()));
    // Queued in wave order: build before ship.
    assert_eq!(out["queued"][0]["id"], build.as_str());
    let shown = progress(&repo, &m);
    assert_eq!(shown["dispatch"]["state"], "running");
    assert_eq!(shown["dispatch"]["wave"], 0);
    let queued = |p: &Value, id: &str| {
        p["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()["queued"]
            .clone()
    };
    assert_eq!(queued(&shown, build), true);
    assert_eq!(runs_of(&repo, build), 0, "build waits on design");

    // Design lands: build follows on its own, and only build.
    let first = first["run"].as_str().unwrap();
    repo.wait_state(first, "ready");
    repo.call("run.merge", &json!({ "run": first }));
    repo.wait_state(first, "landed");
    wait_run_of(&repo, build);
    let shown = progress(&repo, &m);
    assert_eq!(queued(&shown, build), false);
    assert_eq!(queued(&shown, ship), true);
    assert_eq!(runs_of(&repo, ship), 0, "ship waits on build");
    let docs_run = entry(&out["started"], docs)["run"].as_str().unwrap();
    repo.wait_state(docs_run, "ready");
    repo.call("run.merge", &json!({ "run": docs_run }));
    repo.wait_state(docs_run, "landed");
    assert_eq!(progress(&repo, &m)["dispatch"]["wave"], 1);
}

#[test]
fn a_dispatch_skips_live_runs_follows_tasks_set_done_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(&dir);
    let (m, t) = apply(&repo);
    let (design, build, ship, docs) = (&t[0], &t[1], &t[2], &t[3]);
    let mine = repo.start(
        design,
        "claude",
        &json!({ "work": [{ "say": "Working on it." }, { "sleepMs": 60_000 }] }),
        &json!({ "mode": "bypassPermissions" }),
    );
    let stray = repo.refused(
        "milestone.dispatch",
        &json!({ "project": "p", "milestone": m, "tasks": ["t-elsewhere"] }),
    );
    assert!(
        stray.contains("t-elsewhere is not a task of milestone"),
        "{stray}"
    );
    let out = repo.call(
        "milestone.dispatch",
        &json!({ "project": "p", "milestone": m }),
    );
    assert_eq!(ids(&out["skipped"]), [design.as_str()]);
    assert_eq!(out["skipped"][0]["run"], mine.as_str());
    assert_eq!(ids(&out["started"]), [docs.as_str()]);
    assert_eq!(runs_of(&repo, design), 1, "its live run is left alone");

    // The person dispatched it themselves: an edit to a queued task asks nothing.
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": build, "title": "Build the widget, better" }),
    );
    // A person sets design done: build follows.
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": design, "status": "done" }),
    );
    let build_run = wait_run_of(&repo, build);

    let stopped = repo.call("milestone.stop", &json!({ "project": "p", "milestone": m }));
    let runs: Vec<&str> = stopped["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(runs.contains(&build_run.as_str()), "{stopped}");
    assert!(
        !runs.contains(&mine.as_str()),
        "a run it did not start stays"
    );
    assert_eq!(stopped["unqueued"], json!([ship]));
    assert_eq!(repo.run(&build_run)["state"], "stopped");
    assert_eq!(progress(&repo, &m)["dispatch"]["state"], "stopped");

    // Stopped: build set done starts nothing.
    repo.call(
        "task.set",
        &json!({ "project": "p", "id": build, "status": "done" }),
    );
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(runs_of(&repo, ship), 0, "{stopped}");
    // Every task done later: it says it was stopped, not that it finished.
    for t in [ship, docs] {
        repo.call(
            "task.set",
            &json!({ "project": "p", "id": t, "status": "done" }),
        );
    }
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(progress(&repo, &m)["dispatch"]["state"], "stopped");
}
