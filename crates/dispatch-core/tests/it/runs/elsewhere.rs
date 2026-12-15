//! Runs on your other machines: `run.list --everywhere` shows them with their
//! `machine`, and a machine out of reach shows as unreachable, never failed.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{FAKE, Repo, git};
use crate::common::{BIN, Session};

/// Make `from` reach `repo`'s core as machine `box` while the returned flag exists.
fn link(from: &Session, repo: &Repo) -> std::path::PathBuf {
    let flag = from.home.path().join("link-up");
    std::fs::write(&flag, "").unwrap();
    let home = repo.session.home.path().display();
    let script = format!(
        "test -e '{}' && exec env DISPATCH_SESSION=test DISPATCH_CORE_HOME='{home}' '{BIN}' connect --no-start",
        flag.display()
    );
    let mut add = from.command();
    add.args(["machine", "add", "box", "--json"]);
    for word in ["sh", "-c", &script] {
        add.args(["--command", word]);
    }
    assert!(add.output().unwrap().status.success());
    flag
}

/// A second core that reaches `repo`'s core as machine `box`.
fn away_from(repo: &Repo) -> (Session, std::path::PathBuf) {
    let mut away = Session::new();
    away.name = "away".into();
    let flag = link(&away, repo);
    (away, flag)
}

fn everywhere(away: &Session) -> Value {
    away.run_json(&["run", "list", "--everywhere"])
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(150));
    }
}

#[test]
fn another_machines_runs_list_here_with_their_machine_and_stay_when_it_is_out_of_reach() {
    let repo = Repo::new("landing:\n  local: true\n");
    let task = repo.task("Long one", &[]);
    let script = json!({ "work": [{ "say": "Working." }, { "sleepMs": 60_000 }] });
    let run = repo.start(&task, "claude", &script, &json!({}));
    repo.wait_state(&run, "working");
    let (away, flag) = away_from(&repo);

    wait_until("box's run to list here", || {
        everywhere(&away)["runs"]
            .as_array()
            .is_some_and(|runs| runs.iter().any(|r| r["id"] == run.as_str()))
    });
    let listed = everywhere(&away);
    let theirs = &listed["runs"][0];
    assert_eq!(theirs["machine"], "box", "{listed}");
    assert!(theirs.get("unreachableSinceMs").is_none(), "{listed}");
    assert!(listed.get("unreachable").is_none(), "{listed}");
    // Without --everywhere, only this core's own runs.
    assert_eq!(away.run_json(&["run", "list"])["runs"], json!([]));

    // Cut the link: box is out of reach, its run as last seen, not failed.
    std::fs::remove_file(&flag).unwrap();
    repo.session.run_json(&["core", "restart"]);
    wait_until("box to be out of reach", || {
        everywhere(&away)["unreachable"]
            .as_array()
            .is_some_and(|u| u.iter().any(|m| m["machine"] == "box"))
    });
    let listed = everywhere(&away);
    let theirs = &listed["runs"][0];
    assert_eq!(theirs["id"], run.as_str(), "{listed}");
    assert_eq!(theirs["state"], "working", "last observed: {listed}");
    assert!(theirs["unreachableSinceMs"].is_i64(), "{listed}");
    assert_ne!(theirs["state"], "failed");
    let text = String::from_utf8(away.run(&["run", "list", "--everywhere"]).stdout).unwrap();
    assert!(text.contains("box is unreachable"), "{text}");
    repo.call("run.stop", &json!({ "run": run }));
}

#[test]
fn a_run_started_on_another_machine_runs_there_once_its_base_is_pushed() {
    // The remote's agent is the fake one, by its project's config: never a real model.
    let config = format!(
        "landing:\n  local: true\nrunner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    );
    let remote = Repo::new(&config);
    let local = Repo::new("landing:\n  local: true\n");
    link(&local.session, &remote);
    wait_until("box to be up", || {
        local.call("machine.list", &json!({}))["machines"][0]["status"]["state"] == "up"
    });
    let task = remote.task("Do it there", &[]);

    // A base the remote lacks: refused, and nothing starts there.
    std::fs::write(local.dir.join("new.txt"), "x").unwrap();
    git(&local.dir, &["add", "-A"]);
    git(&local.dir, &["commit", "-qm", "local only"]);
    let params = json!({ "project": "p", "task": task, "on": "box" });
    let refused = local.refused("run.start", &params);
    assert!(
        refused.contains("1 commit that origin/main lacks"),
        "{refused}"
    );
    assert_eq!(
        remote.call("run.list", &json!({ "all": true }))["runs"],
        json!([])
    );

    // Pushed: it starts there, from the CLI in the project's folder.
    git(&local.dir, &["push", "-q", "origin", "main"]);
    let out = local
        .session
        .command()
        .current_dir(&local.dir)
        .args(["run", "start", &task, "--on", "box", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let started: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(started["machine"], "box", "{started}");
    let id = started["id"].as_str().unwrap().to_owned();
    assert_eq!(
        remote.run(&id)["task"],
        task.as_str(),
        "the run is the remote's"
    );
    assert_eq!(
        local.call("run.list", &json!({ "all": true }))["runs"],
        json!([])
    );
    let listed = local.call("run.list", &json!({ "all": true, "everywhere": true }));
    assert!(
        listed["runs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == id.as_str() && r["machine"] == "box"),
        "{listed}"
    );
}
