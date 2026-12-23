//! Phase 6: devices share a project through a home that cannot read it.
//! Two devices share a team key through an invite link; a removed device
//! cannot open later changes.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::common::{BIN, Session};

fn json_out(cmd: &mut Command) -> Value {
    let out = cmd.arg("--json").output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// A device: its own core, a folder for the project, and a pipe to the host.
struct Device {
    session: Session,
    folder: tempfile::TempDir,
}

impl Device {
    fn new(name: &str, host: &Session) -> Device {
        let mut session = Session::new();
        session.name = name.into();
        let folder = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
        let device = Device { session, folder };
        let host_home = host.home.path().to_str().unwrap().to_owned();
        let mut add = device.session.command();
        add.args(["machine", "add", "hostbox"]);
        for word in [
            "env",
            "DISPATCH_SESSION=test",
            &format!("DISPATCH_CORE_HOME={host_home}"),
            BIN,
            "connect",
        ] {
            add.args(["--command", word]);
        }
        json_out(&mut add);
        wait_until("the host to be reachable", || {
            device.run(&["machine", "list"])["machines"][0]["status"]["state"] == "up"
        });
        device
    }

    fn run(&self, args: &[&str]) -> Value {
        json_out(
            self.session
                .command()
                .current_dir(self.folder.path())
                .args(args),
        )
    }

    fn try_run(&self, args: &[&str]) -> std::process::Output {
        self.session
            .command()
            .current_dir(self.folder.path())
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    }

    fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self.run(&["task", "list", "--all"])["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["fields"]["title"].as_str().unwrap().to_owned())
            .collect();
        titles.sort();
        titles
    }

    fn link(&self, team: &str, sealed: &str) {
        self.run(&[
            "project",
            "link",
            "--machine",
            "hostbox",
            "--project",
            sealed,
            "--path",
            self.folder.path().to_str().unwrap(),
            "--team",
            team,
        ]);
    }
}

/// Every byte the host keeps, as text, to search for plaintext.
fn host_bytes(dir: &Path) -> String {
    let mut out = String::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.push_str(&host_bytes(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push_str(&String::from_utf8_lossy(&bytes));
        }
    }
    out
}

/// What the scenario has made so far.
struct Scene {
    host: Session,
    alice: Device,
    team: String,
    phrase: String,
    id: String,
    secret: Value,
    sealed: String,
}

/// Alice founds a team on the host and shares a project into it.
fn found_and_share() -> Scene {
    let host = Session::new();
    json_out(host.command().args(["project", "list"]));
    let alice = Device::new("alice", &host);

    // Alice founds the team and shares a project into it.
    let founded = alice.run(&["team", "found", "--machine", "hostbox", "--name", "alice"]);
    let team = founded["team"].as_str().unwrap().to_owned();
    let phrase = founded["recoveryPhrase"].as_str().unwrap().to_owned();
    assert_eq!(phrase.split_whitespace().count(), 24);
    alice.run(&[
        "project",
        "add",
        alice.folder.path().to_str().unwrap(),
        "--name",
        "work",
    ]);
    let secret = alice.run(&[
        "task",
        "create",
        "Secret launch plan Zephyr",
        "--status",
        "ready",
    ]);
    let id = secret["task"]["id"].as_str().unwrap().to_owned();
    let shared = alice.run(&["project", "share", "--team", &team]);
    let sealed = shared["home"]["project"].as_str().unwrap().to_owned();
    wait_until("alice's board after sharing", || {
        alice.titles() == ["Secret launch plan Zephyr"]
    });

    Scene {
        host,
        alice,
        team,
        phrase,
        id,
        secret,
        sealed,
    }
}

/// Bob joins with an invite link; the link then works no more.
fn join_bob(s: &Scene) -> (Device, Value) {
    let (host, alice, team, sealed) = (&s.host, &s.alice, &s.team, &s.sealed);
    // Bob joins with an invite link and links the project.
    let link = alice.run(&["team", "invite", team])["link"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(link.contains('#'), "the secret is after #: {link}");
    let bob = Device::new("bob", host);
    let joined = bob.run(&["team", "join", &link, "--name", "bob"]);
    let names: Vec<&str> = joined["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"alice") && names.contains(&"bob"),
        "{names:?}"
    );
    bob.link(team, sealed);
    wait_until("bob to see the board", || bob.titles() == alice.titles());

    // The link works once.
    let carol = Device::new("carol", host);
    let again = carol.try_run(&["team", "join", &link, "--name", "carol"]);
    assert!(!again.status.success(), "an invite works once");

    (bob, joined)
}

/// Both devices settle a stale edit and a contested claim alike, and the
/// host's files hold none of it.
fn contest(s: &Scene, bob: &Device) {
    let (host, alice, id, secret) = (&s.host, &s.alice, &s.id, &s.secret);
    // Both devices decide a stale edit and a contested claim the same way.
    let rev = secret["task"]["revs"]["status"]
        .as_u64()
        .unwrap()
        .to_string();
    let base = format!(r#"{{"status":{rev}}}"#);
    alice.run(&["task", "set", id, "--status", "working", "--base", &base]);
    let _ = bob.try_run(&["task", "set", id, "--status", "dropped", "--base", &base]);
    alice.run(&["task", "claim", id, "--holder", "alice-run"]);
    let _ = bob.try_run(&["task", "claim", id, "--holder", "bob-run"]);
    // Each device names the project by its own local id; compare the rest.
    let state = |d: &Device| {
        let task = d.run(&["task", "get", id]);
        let holders: Vec<Value> = d.run(&["call", "events.subscribe"])["claims"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["holder"].clone())
            .collect();
        (
            task["fields"]["status"].clone(),
            task["pending"].clone(),
            holders,
        )
    };
    wait_until("both devices to agree", || {
        let (a, b) = (state(alice), state(bob));
        a == b && a.1 == false
    });
    // Whichever change the home lined up first won, on both devices alike.
    let (status, _, holders) = state(alice);
    assert!(status == "working" || status == "dropped", "{status}");
    assert_eq!(holders.len(), 1, "one claim, not two: {holders:?}");

    // The home cannot read any of it.
    let bytes = host_bytes(host.home.path());
    assert!(
        !bytes.contains("Zephyr"),
        "the host's files hold no task title"
    );
    assert!(!bytes.contains("alice-run"), "nor a claim's holder");
}

#[test]
fn devices_share_a_sealed_project_and_a_removed_device_cannot_read_on() {
    let s = found_and_share();
    let (bob, joined) = join_bob(&s);
    contest(&s, &bob);
    let (host, alice, team, phrase, sealed) = (&s.host, &s.alice, &s.team, &s.phrase, &s.sealed);
    // Bob is removed; what Alice writes after that, Bob cannot open.
    let bob_id = joined["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["me"] == true)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let after = alice.run(&["team", "remove", "--team", team, "--device", &bob_id]);
    assert_eq!(after["epoch"], 1);
    alice.run(&["task", "create", "After bob left"]);
    wait_until("alice to see her new task", || {
        alice.titles().contains(&"After bob left".to_owned())
    });
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        !bob.titles().contains(&"After bob left".to_owned()),
        "bob never opens the new epoch"
    );

    // Every device lost: the phrase alone brings a new one in.
    let dave = Device::new("dave", host);
    let recovered = dave.run(&[
        "team",
        "recover",
        "--team",
        team,
        "--machine",
        "hostbox",
        "--phrase",
        phrase,
        "--name",
        "dave",
    ]);
    assert!(
        recovered["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == "dave")
    );
    dave.link(team, sealed);
    wait_until("dave to see the whole board", || {
        dave.titles() == alice.titles()
    });
}

#[test]
fn a_teammate_finds_a_shared_project_by_name_and_the_host_cannot_read_it() {
    let s = found_and_share();
    let (bob, _) = join_bob(&s);
    let carol = Device::new("carol", &s.host);
    let link = s.alice.run(&["team", "invite", &s.team])["link"].clone();
    carol.run(&["team", "join", link.as_str().unwrap(), "--name", "carol"]);

    let list = carol.run(&["team", "projects", &s.team]);
    let found = &list["projects"][0];
    assert_eq!(found["project"], s.sealed.as_str(), "{list}");
    assert_eq!(found["name"], "work", "{list}");
    assert_eq!(found["by"], "alice", "{list}");
    assert_eq!(found.get("here"), None, "not added yet: {list}");
    let here = &bob.run(&["team", "projects", &s.team])["projects"][0];
    assert!(here["here"].is_string(), "{here}");
    assert_eq!(here["waiting"], 0);

    // The host keeps the description, not what it says.
    let raw = json_out(s.host.command().args([
        "call",
        "sealed.list",
        &serde_json::json!({ "team": s.team }).to_string(),
    ]));
    let about = &raw["entries"][0]["about"];
    assert!(about.is_object(), "{raw}");
    assert!(!about.to_string().contains("work"), "{about}");
}

#[test]
fn a_device_that_leaves_forgets_the_team() {
    let s = found_and_share();
    let (bob, _) = join_bob(&s);
    // A core host has no sign-ins, so a teammate still takes Bob off the list.
    let left = bob.run(&["team", "leave", "--team", &s.team]);
    assert_eq!(left["signedOut"], false, "{left}");
    let teams = bob.run(&["team", "members"]);
    assert_eq!(teams["teams"], serde_json::json!([]), "{teams}");
    // Bob's copy of the board is his own now, and takes changes.
    let kept = bob.run(&["project", "list"])["projects"][0].clone();
    assert_eq!(kept.get("home"), None, "{kept}");
    bob.run(&["task", "create", "Bob's own"]);
    assert_eq!(bob.titles(), ["Bob's own", "Secret launch plan Zephyr"]);
    let again = bob.try_run(&["team", "leave", "--team", &s.team]);
    assert!(!again.status.success(), "a team left is gone here");
    // Alice's team carries on.
    assert_eq!(
        s.alice.run(&["team", "members"])["teams"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
