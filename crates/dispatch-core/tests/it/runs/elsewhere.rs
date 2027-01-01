//! Runs on your other machines: `run.list --everywhere` shows them with their
//! `machine`, and a machine out of reach shows as unreachable, never failed.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{FAKE, Repo, git};
use crate::common::{BIN, Session};

/// Make `from` reach `repo`'s core as machine `box` while the returned flag exists.
pub fn link(from: &Session, repo: &Repo) -> std::path::PathBuf {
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
    let deadline = Instant::now() + Duration::from_mins(1);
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

/// A local path is never cloned: `mac`'s origin becomes a remote address with
/// a token that must stay on `mac`. No network is used: the cloud's clone is
/// made here first, from the bare origin.
fn remote_origin(mac: &Repo, cloud: &Session, task: &str) {
    let local_origin = mac.origin.to_str().unwrap().to_owned();
    let on = json!({ "project": "p", "task": task, "on": "cloud" });
    let refused = mac.refused("run.start", &on);
    assert!(refused.contains("not a repo to clone"), "{refused}");
    let clones = cloud.home.path().join("cloud/cloud/clones");
    std::fs::create_dir_all(&clones).unwrap();
    git(&clones, &["clone", "-q", &local_origin, "p"]);
    let secret = "https://me:ghp_secret@github.com/acme/app.git";
    git(&mac.dir, &["remote", "set-url", "origin", secret]);
}

/// Every byte under `dir`, as text, to search for a secret.
fn bytes_under(dir: &std::path::Path) -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.push_str(&bytes_under(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    out
}

/// `machine add <name>` on `from`, through a `connect` pipe to `to`'s core; waits until it is up.
fn add_pipe(from: &Session, name: &str, to: &Session) {
    let home = format!("DISPATCH_CORE_HOME={}", to.home.path().display());
    let session = format!("DISPATCH_SESSION={}", to.name);
    let mut add = from.command();
    add.args(["machine", "add", name, "--json"]);
    for word in [
        "env",
        &session,
        &home,
        "DISPATCH_MACHINE_WATCH=off",
        BIN,
        "connect",
    ] {
        add.args(["--command", word]);
    }
    assert!(add.output().unwrap().status.success());
    wait_until(&format!("{name} to be up"), || {
        from.run_json(&["machine", "list"])["machines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == name && m["status"]["state"] == "up")
    });
}

#[test]
fn a_run_started_on_a_cloud_machine_joins_it_to_the_team_and_runs_there() {
    // The cloud's agent is the fake one, by the project's own config: never a real model.
    let config = format!(
        "landing:\n  local: true\nrunner:\n  agents:\n    claude:\n      program: {FAKE}\n"
    );
    let mac = Repo::new(&config);
    let host = Session::new();
    host.run_json(&["project", "list"]);
    let mut cloud = Session::new();
    cloud.name = "cloud".into();
    cloud.run_json(&["project", "list"]);
    add_pipe(&mac.session, "hostbox", &host);
    add_pipe(&mac.session, "cloud", &cloud);
    let task = mac.task("Do it there", &[]);

    // A project only on this machine: refused, with the command that shares it.
    let founded = mac
        .session
        .run_json(&["team", "found", "--machine", "hostbox", "--name", "mac"]);
    let team = founded["team"].as_str().unwrap().to_owned();
    let only_here = json!({ "project": "p", "task": task, "on": "cloud" });
    let refused = mac.refused("run.start", &only_here);
    assert!(refused.contains("only on this machine"), "{refused}");
    assert!(
        refused.contains(&format!("project share p --team {team}")),
        "{refused}"
    );

    mac.call("project.share", &json!({ "project": "p", "team": team }));
    // A base the remote lacks: refused, and the cloud is not touched.
    std::fs::write(mac.dir.join("new.txt"), "x").unwrap();
    git(&mac.dir, &["add", "-A"]);
    git(&mac.dir, &["commit", "-qm", "local only"]);
    let refused = mac.refused("run.start", &only_here);
    assert!(
        refused.contains("1 commit that origin/main lacks"),
        "{refused}"
    );
    assert_eq!(cloud.run_json(&["project", "list"])["projects"], json!([]));

    // Pushed, but the cloud is not in the team: `--on` never joins it on its own.
    git(&mac.dir, &["push", "-q", "origin", "main"]);
    let refused = mac.refused("run.start", &only_here);
    assert!(
        refused.contains(&format!("cloud join cloud --teams {team}")),
        "{refused}"
    );
    // Joining only the team named, from the person's own terminal.
    let joined = mac.call(
        "cloud.join",
        &json!({ "machine": "cloud", "teams": [team] }),
    );
    assert_eq!(joined["teams"][0]["ok"], true, "{joined}");
    let none = mac.call("cloud.join", &json!({ "machine": "cloud", "teams": [] }));
    assert_eq!(none["teams"], json!([]), "none named, none joined");
    remote_origin(&mac, &cloud, &task);
    // Now it links its copy and runs the same task.
    let out = mac
        .session
        .command()
        .current_dir(&mac.dir)
        .args(["run", "start", &task, "--on", "cloud", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let started: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(started["machine"], "cloud", "{started}");
    let id = started["id"].as_str().unwrap().to_owned();
    let there = cloud.run_json(&["run", "get", &id]);
    assert_eq!(
        there["task"],
        task.as_str(),
        "the same task, on the cloud: {there}"
    );
    let copy = &cloud.run_json(&["project", "list"])["projects"][0];
    assert_eq!(copy["name"], "p", "{copy}");
    assert!(copy["path"].as_str().unwrap().contains("clones"), "{copy}");
    assert!(
        !bytes_under(cloud.home.path()).contains("ghp_secret"),
        "the token stayed here"
    );
    assert_eq!(
        mac.call("run.list", &json!({ "all": true }))["runs"],
        json!([])
    );
    let listed = mac.call("run.list", &json!({ "all": true, "everywhere": true }));
    let theirs = listed["runs"].as_array().unwrap();
    assert!(
        theirs
            .iter()
            .any(|r| r["id"] == id.as_str() && r["machine"] == "cloud"),
        "{listed}"
    );

    // Joining again finds it in the team already.
    let joined = mac.call(
        "cloud.join",
        &json!({ "machine": "cloud", "teams": [team] }),
    );
    assert_eq!(joined["teams"][0]["said"], "already in it", "{joined}");

    // A Dispatch server holds no runs: never a place to start one.
    mac.session
        .run_json(&["machine", "add", "srv", "--server", "http://127.0.0.1:9"]);
    let on_server = json!({ "project": "p", "task": task, "on": "srv" });
    wait_until("the server to be refused", || {
        mac.refused("run.start", &on_server).contains("is a server")
    });
}

#[test]
fn only_the_operator_lists_other_machines_runs() {
    let repo = Repo::new("landing:\n  local: true\n");
    let (_, token) = repo.session.token_terminal();
    let out = repo
        .session
        .run_as(&token, &["run", "list", "--everywhere"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "token {token:?}: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(said.contains("needs the operator"), "{said}");
    assert!(
        repo.session
            .run_as(&token, &["run", "list"])
            .status
            .success()
    );
}
