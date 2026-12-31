//! Moving a project's home to a machine that cannot reach this one, and
//! back: a Mac and the server it reaches over SSH (`cloud`'s fake one).

use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use crate::cloud::{Setup, setup};
use crate::link::{id_of, wait_until};

/// `cloud`'s pair with the box set up as a machine, and here a project whose
/// origin the box can clone.
struct Moving {
    s: Setup,
    folder: tempfile::TempDir,
    _origin: tempfile::TempDir,
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

impl Moving {
    fn new() -> Moving {
        let s = setup();
        let origin = tempfile::tempdir().unwrap();
        git(origin.path(), &["init", "-q", "--bare", "-b", "main"]);
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("code.txt"), "code\n").unwrap();
        git(dir, &["add", "code.txt"]);
        git(dir, &["commit", "-q", "-m", "first"]);
        // Reached over the fake `ssh`, as a real origin would be.
        let url = format!("git@box:{}", origin.path().display());
        git(dir, &["remote", "add", "origin", &url]);
        let there = origin.path().display().to_string();
        git(dir, &["push", "-q", &there, "main"]);
        // As a push to `origin` itself would have left it.
        git(dir, &["update-ref", "refs/remotes/origin/main", "main"]);
        // Settings that were never committed go along all the same.
        std::fs::create_dir_all(dir.join(".dispatch")).unwrap();
        std::fs::write(dir.join(".dispatch/config.yml"), "key: APP\n").unwrap();
        s.here
            .run_json(&["project", "add", dir.to_str().unwrap(), "--name", "app"]);
        s.here.run_json(&["cloud", "add", "ssh", "box"]);
        Moving {
            s,
            folder,
            _origin: origin,
        }
    }

    fn here(&self, args: &[&str]) -> Value {
        self.s.here.run_json(args)
    }

    /// The same command on the box, for its `app`.
    fn there(&self, method: &str, mut params: Value) -> Value {
        params["project"] = "app".into();
        let out = self.s.here.run(&[
            "call",
            "machine.call",
            &json!({ "machine": "cloud", "method": method, "params": params }).to_string(),
        ]);
        assert!(
            out.status.success(),
            "{method}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn titles(list: &Value) -> Vec<String> {
        let mut titles: Vec<String> = list["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["fields"]["title"].as_str().unwrap().to_owned())
            .collect();
        titles.sort();
        titles
    }

    fn wait_same(&self, want: &[&str]) {
        wait_until("both boards to agree", || {
            Self::titles(&self.here(&["task", "list", "--project", "app"])) == want
                && Self::titles(&self.there("task.list", json!({}))) == want
        });
    }
}

#[test]
fn a_moved_project_lives_on_the_other_machine_and_comes_back_whole() {
    let m = Moving::new();
    let first = id_of(&m.here(&["task", "create", "--project", "app", "before"]));
    let file = m.folder.path().join("note.txt");
    std::fs::write(&file, "attached\n").unwrap();
    let attach = json!({ "project": "app", "id": first, "file": file }).to_string();
    m.s.here.run(&["call", "task.attach", &attach]);

    let moved = m.here(&["project", "move", "app", "--to", "cloud"]);
    assert_eq!(moved["machine"], "cloud", "{moved}");
    assert_eq!(moved["files"], 1, "{moved}");
    assert_eq!(moved["notes"], json!([]), "everything is pushed: {moved}");
    // It is at home there, in a clone of its own, settings included.
    assert_eq!(m.here(&["project", "home", "app"])["machine"], "cloud");
    assert!(m.there("project.home", json!({})).get("machine").is_none());
    let clone = Path::new(moved["path"].as_str().unwrap());
    assert!(clone.join("code.txt").exists());
    let config = std::fs::read_to_string(clone.join(".dispatch/config.yml")).unwrap();
    assert_eq!(config, "key: APP\n");

    // The task's history came along, who and when included.
    let told = |v: Value| (v["changes"].clone(), v["partial"].clone());
    let mine = told(m.here(&["task", "history", "--project", "app", &first]));
    assert!(mine.0.as_array().is_some_and(|c| c.len() > 1), "{mine:?}");
    assert_eq!(mine.1, false, "{mine:?}");
    assert_eq!(told(m.there("task.history", json!({ "id": first }))), mine);

    // Both sides go on changing one board.
    m.here(&["task", "create", "--project", "app", "from here"]);
    m.there("task.create", json!({ "title": "from there" }));
    m.wait_same(&["before", "from here", "from there"]);

    // A run may start there now: its copy is this very project.
    let project = m.here(&["project", "list"])["projects"][0]["id"].clone();
    let place = json!({ "machine": "cloud", "project": "app" }).to_string();
    let out = m.s.here.run(&["call", "cloud.place", &place]);
    let placed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(placed["project"], project);

    // Moved again, it changes nothing: the board there is the newer one.
    let again = m.here(&["project", "move", "app", "--to", "cloud"]);
    assert_eq!(again["files"], 1, "{again}");
    m.wait_same(&["before", "from here", "from there"]);

    // And back. The box is not left with a copy that hears no more.
    let back = m.here(&["project", "home", "app", "--here"]);
    assert!(back.get("machine").is_none(), "{back}");
    let left = m.s.remote.run_json(&["project", "list"]);
    assert_eq!(left["projects"], json!([]), "{left}");
    m.here(&["task", "create", "--project", "app", "home again"]);
    assert_eq!(
        Moving::titles(&m.here(&["task", "list", "--project", "app"])),
        ["before", "from here", "from there", "home again"]
    );

    // A round trip can start over.
    m.here(&["project", "move", "app", "--to", "cloud"]);
    m.wait_same(&["before", "from here", "from there", "home again"]);
}

#[test]
fn an_automation_approved_here_still_fires_after_the_move_and_no_other_does() {
    let m = Moving::new();
    let set = |name: &str| {
        let made = json!({ "project": "app", "name": name, "instructions": "Look around.",
                           "trigger": { "on": "schedule", "cron": "0 2 * * *" } });
        let made = m.here(&["call", "automation.set", &made.to_string()]);
        (made["id"].clone(), made["fingerprint"].clone())
    };
    let (id, print) = set("nightly");
    set("never approved");
    let yes = json!({ "project": "app", "automation": id, "fingerprint": print });
    m.here(&["call", "automation.approve", &yes.to_string()]);
    let moved = m.here(&["project", "move", "app", "--to", "cloud"]);
    assert_eq!(moved["notes"], json!([]), "{moved}");
    let there = m.there("automation.list", json!({}));
    let approved: Vec<_> = there["automations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["approved"] == true)
        .map(|a| a["name"].clone())
        .collect();
    assert_eq!(approved, ["nightly"], "{there}");
}

#[test]
fn a_move_that_cannot_work_changes_nothing() {
    let m = Moving::new();
    m.here(&["task", "create", "--project", "app", "stays"]);
    // Another project there has the name.
    let other = tempfile::tempdir().unwrap();
    m.s.remote.run_json(&[
        "project",
        "add",
        other.path().to_str().unwrap(),
        "--name",
        "app",
    ]);
    let refused = |args: &[&str]| {
        let out = m.s.here.run(args);
        assert!(!out.status.success(), "{args:?} should be refused");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let why = refused(&["project", "move", "app", "--to", "cloud"]);
    assert!(why.contains("already has a project `app`"), "{why}");
    let why = refused(&["project", "move", "app", "--to", "nowhere"]);
    assert!(why.contains("no machine `nowhere`"), "{why}");
    assert!(m.here(&["project", "home", "app"]).get("machine").is_none());
    m.here(&["task", "create", "--project", "app", "still here"]);
    assert_eq!(
        Moving::titles(&m.here(&["task", "list", "--project", "app"])),
        ["stays", "still here"]
    );
}

#[test]
fn what_is_not_pushed_is_said_when_a_project_moves() {
    let m = Moving::new();
    std::fs::write(m.folder.path().join("code.txt"), "more\n").unwrap();
    git(m.folder.path(), &["commit", "-q", "-am", "second"]);
    let moved = m.here(&["project", "move", "app", "--to", "cloud"]);
    let note = moved["notes"][0].as_str().unwrap_or_default();
    assert!(note.contains("on no remote"), "{moved}");
}

#[test]
fn a_move_cut_short_loses_nothing_and_moving_again_finishes_it() {
    let m = Moving::new();
    m.here(&["task", "create", "--project", "app", "before"]);
    m.here(&["project", "move", "app", "--to", "cloud"]);
    // As if the board had never arrived: that machine does not know it.
    m.s.remote.run_json(&["project", "remove", "app"]);
    m.here(&["task", "create", "--project", "app", "meanwhile"]);
    assert_eq!(
        Moving::titles(&m.here(&["task", "list", "--project", "app"])),
        ["before", "meanwhile"]
    );
    m.here(&["project", "move", "app", "--to", "cloud"]);
    m.wait_same(&["before", "meanwhile"]);
}

#[test]
fn a_project_comes_home_from_a_machine_added_by_hand_too() {
    let m = Moving::new();
    // The same box, by `machine add`: it cannot reach this machine either.
    let reach = ["ssh", "box", "~/.local/bin/dispatch-core", "connect"];
    let add = json!({ "name": "byhand", "command": reach });
    m.here(&["call", "machine.add", &add.to_string()]);
    wait_until("the box to be up under its other name", || {
        let list = m.here(&["machine", "list"]);
        let all = list["machines"].as_array().unwrap();
        all.iter()
            .any(|m| m["name"] == "byhand" && m["status"]["state"] == "up")
    });
    m.here(&["task", "create", "--project", "app", "before"]);
    m.here(&["project", "move", "app", "--to", "byhand"]);
    m.here(&["task", "create", "--project", "app", "while away"]);
    m.wait_same(&["before", "while away"]);

    let back = m.here(&["project", "home", "app", "--here"]);
    assert!(back.get("machine").is_none(), "{back}");
    assert_eq!(
        Moving::titles(&m.here(&["task", "list", "--project", "app"])),
        ["before", "while away"]
    );
    let left = m.s.remote.run_json(&["project", "list"]);
    assert_eq!(left["projects"], json!([]), "{left}");

    // The box's own project stays there: it could not follow it here.
    let theirs = tempfile::tempdir().unwrap();
    let path = theirs.path().to_str().unwrap();
    let id =
        m.s.remote
            .run_json(&["project", "add", path, "--name", "theirs"])["id"]
            .clone();
    let copy = tempfile::tempdir().unwrap();
    let link = json!({ "machine": "byhand", "project": id, "path": copy.path(), "name": "theirs" });
    m.here(&["call", "project.link", &link.to_string()]);
    let out = m.s.here.run(&["project", "home", "theirs", "--here"]);
    let why = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(why.contains("cannot reach"), "{why}");
    let left = m.s.remote.run_json(&["project", "list"]);
    assert_eq!(left["projects"][0]["name"], "theirs", "{left}");
}
