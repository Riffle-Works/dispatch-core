//! Linking to a Dispatch server: a WebSocket signed in with the device
//! token `server login` keeps, carrying the same messages a program's pipe
//! does. The server here is `fake_server`: a relay to a hosting core's blind
//! home that adds what only a server answers.

use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::common::{BIN, Session};
use crate::fake_server::{FakeServer, forbidden};

fn json_out(cmd: &mut Command) -> Value {
    let out = cmd.arg("--json").output().unwrap();
    assert!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

pub fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(25);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// A device with its own core and project folder.
pub struct Device {
    pub session: Session,
    pub folder: tempfile::TempDir,
}

impl Device {
    pub fn new(name: &str) -> Device {
        let mut session = Session::new();
        session.name = name.into();
        Device {
            session,
            folder: tempfile::Builder::new().prefix("proj-").tempdir().unwrap(),
        }
    }

    /// Keep `token` where `server login` would have.
    pub fn plant_token(&self, server: &FakeServer, token: &str) {
        let keys = self.session.dir().join("keys");
        std::fs::create_dir_all(&keys).unwrap();
        terminals::platform::make_private(&keys).unwrap();
        let host = server.url.trim_start_matches("http://").replace(':', "_");
        let file = keys.join(format!("server-{host}.token"));
        std::fs::write(&file, token).unwrap();
        terminals::platform::make_private(&file).unwrap();
    }

    pub fn add_server(&self, server: &FakeServer) {
        self.run(&["machine", "add", "team", "--server", &server.url]);
    }

    pub fn status(&self) -> Value {
        self.run(&["machine", "list"])["machines"][0]["status"].clone()
    }

    pub fn run(&self, args: &[&str]) -> Value {
        json_out(
            self.session
                .command()
                .current_dir(self.folder.path())
                .args(args),
        )
    }

    /// This device's key id in `team`.
    pub fn me(&self, team: &str) -> String {
        self.run(&["team", "devices", team])["devices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["me"] == true)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    pub fn titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self.run(&["task", "list", "--all"])["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["fields"]["title"].as_str().unwrap().to_owned())
            .collect();
        titles.sort();
        titles
    }
}

/// A device signed in to `server` and linked to it as machine `team`.
pub fn linked(name: &str, server: &FakeServer) -> Device {
    let device = Device::new(name);
    device.plant_token(server, "tok-good");
    device.add_server(server);
    wait_until("the server to be reachable", || {
        device.status()["state"] == "up"
    });
    device
}

/// What founding and sharing made.
pub struct Founded {
    pub alice: Device,
    pub team: String,
    pub sealed: String,
    pub phrase: String,
}

/// Alice founds a team on the server and shares a project with one task.
pub fn found_and_share(server: &FakeServer) -> Founded {
    let alice = linked("alice", server);
    let founded = alice.run(&["team", "found", "--machine", "team", "--name", "alice"]);
    let team = founded["team"].as_str().unwrap().to_owned();
    let phrase = founded["recoveryPhrase"].as_str().unwrap().to_owned();
    alice.run(&[
        "project",
        "add",
        alice.folder.path().to_str().unwrap(),
        "--name",
        "work",
    ]);
    alice.run(&["task", "create", "Plan the launch", "--status", "ready"]);
    let shared = alice.run(&["project", "share", "--team", &team]);
    let sealed = shared["home"]["project"].as_str().unwrap().to_owned();
    wait_until("alice's board after sharing", || {
        alice.titles() == ["Plan the launch"]
    });
    Founded {
        alice,
        team,
        sealed,
        phrase,
    }
}

/// Bob joins with an invite link Alice makes and links the project.
pub fn join_bob(server: &FakeServer, alice: &Device, team: &str, sealed: &str) -> Device {
    let link = alice.run(&["team", "invite", team])["link"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        link.contains(&format!("@{}#", server.url)),
        "a server is named by its address: {link}"
    );
    let bob = linked("bob", server);
    bob.run(&["team", "join", &link, "--name", "bob"]);
    bob.run(&[
        "project",
        "link",
        "--machine",
        "team",
        "--project",
        sealed,
        "--path",
        bob.folder.path().to_str().unwrap(),
        "--team",
        team,
    ]);
    wait_until("bob to see the board", || bob.titles() == alice.titles());
    bob
}

#[test]
fn two_devices_share_a_board_through_a_server_over_websockets() {
    let server = FakeServer::start("tok-good");
    let Founded {
        alice,
        team,
        sealed,
        ..
    } = found_and_share(&server);
    let bob = join_bob(&server, &alice, &team, &sealed);
    bob.run(&["task", "create", "Bob's follow-up"]);
    wait_until("alice to see bob's task", || {
        alice.titles().contains(&"Bob's follow-up".to_owned())
    });

    // The machine is a server, stored without its token.
    let machine = &alice.run(&["machine", "list"])["machines"][0];
    assert_eq!(machine["server"], server.url.as_str());
    assert_eq!(machine["command"], serde_json::json!([]));
    assert!(!machine.to_string().contains("tok-good"), "{machine}");
    let auth = server.with(|s| s.auth.clone());
    assert_ne!(auth.len(), 0);
    assert!(auth.iter().all(|a| a == "Bearer tok-good"), "{auth:?}");
}

#[test]
fn a_refused_token_leaves_the_server_down_until_signed_in_again() {
    let server = FakeServer::start("tok-good");
    let device = Device::new("alice");
    device.plant_token(&server, "tok-revoked");
    device.add_server(&server);
    wait_until("the refusal to show", || {
        let status = device.status();
        status["state"] == "down"
            && status["error"]
                .as_str()
                .is_some_and(|e| e.contains("sign this core in again"))
    });

    // Signed in again, it comes up on its own.
    device.plant_token(&server, "tok-good");
    wait_until("the server to be reachable", || {
        device.status()["state"] == "up"
    });
}

#[test]
fn a_server_without_a_token_says_to_sign_in() {
    let server = FakeServer::start("tok-good");
    let device = Device::new("alice");
    device.add_server(&server);
    wait_until("the reason to show", || {
        device.status()["error"]
            .as_str()
            .is_some_and(|e| e.contains("server login"))
    });
    assert!(
        server.with(|s| s.auth.is_empty()),
        "no token, no connection"
    );
    let bad = device
        .session
        .command()
        .args(["machine", "add", "other", "--server", "ftp://x", "--json"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}

#[test]
fn each_device_proves_its_key_on_the_server_after_founding_joining_or_recovering() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let carol = linked("carol", &server);
    carol.run(&[
        "team",
        "recover",
        "--team",
        &f.team,
        "--machine",
        "team",
        "--phrase",
        &f.phrase,
        "--name",
        "carol",
    ]);
    let proofs = server.with(|s| s.proofs.clone());
    for device in [&f.alice, &bob, &carol] {
        let id = device.me(&f.team);
        assert!(
            proofs.contains(&(id.clone(), true)),
            "{id} proved: {proofs:?}"
        );
    }
    assert!(proofs.iter().all(|(_, ok)| *ok), "{proofs:?}");

    // A link that opens again proves again.
    let bob_id = bob.me(&f.team);
    let count = || server.with(|s| s.proofs.iter().filter(|(d, _)| *d == bob_id).count());
    let before = count();
    bob.run(&["core", "restart"]);
    bob.run(&["machine", "list"]);
    wait_until("bob's core to prove again", || count() > before);
}

#[test]
fn a_device_that_knows_only_the_server_finds_its_team_and_recovers_it() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let carol = linked("carol", &server);
    let hosted = || {
        carol
            .session
            .command()
            .args(["team", "hosted", "--machine", "team", "--json"])
            .output()
            .unwrap()
    };
    assert!(!hosted().status.success(), "an empty line names no team");

    // Facts from before the founding name no team; later ones do.
    line_fact(
        &server,
        1,
        &serde_json::json!({ "kind": "device.connected", "team": null }),
    );
    line_fact(
        &server,
        2,
        &serde_json::json!({ "kind": "device.connected", "team": f.team }),
    );
    let found = carol.run(&["team", "hosted", "--machine", "team"]);
    assert_eq!(found["team"], f.team.as_str());

    carol.run(&[
        "team",
        "recover",
        "--team",
        &f.team,
        "--machine",
        "team",
        "--phrase",
        &f.phrase,
    ]);
    assert!(listed(&carol, &f.team, &carol.me(&f.team)).is_some());
}

#[test]
fn a_server_claiming_another_machines_id_is_never_routed_to() {
    let server = FakeServer::start("tok-good");
    let device = linked("alice", &server);
    let other = Session::new();
    let mut add = device.session.command();
    add.args(["machine", "add", "box"]);
    for word in [
        "env",
        "DISPATCH_SESSION=test",
        &format!("DISPATCH_CORE_HOME={}", other.home.path().display()),
        BIN,
        "connect",
    ] {
        add.args(["--command", word]);
    }
    json_out(&mut add);
    let machines = || device.run(&["machine", "list"])["machines"].clone();
    wait_until("box to be reachable", || {
        machines()[0]["status"]["machineId"].is_string()
    });
    let box_id = machines()[0]["status"]["machineId"]
        .as_str()
        .unwrap()
        .to_owned();

    // The server now claims to be box, and its link opens again.
    server.with(|s| s.whoami = Some(box_id.clone()));
    device.run(&["core", "restart"]);
    wait_until("both to be up", || {
        let m = machines();
        m[0]["status"]["state"] == "up" && m[1]["status"]["state"] == "up"
    });
    let m = machines();
    assert_eq!(m[1]["name"], "team");
    assert!(m[1]["status"].get("machineId").is_none(), "{m}");
    assert_eq!(m[0]["status"]["machineId"], box_id.as_str());
    assert_eq!(server.calls("machine.whoami"), 0, "a server is never asked");

    // A handover to box's id goes to box, never the server.
    let project = device.run(&["project", "add", device.folder.path().to_str().unwrap()]);
    let id = project["id"].as_str().unwrap().to_owned();
    let handed = device.run(&[
        "link",
        "handover",
        "--project",
        &id,
        "--to",
        &box_id,
        "--project-there",
        "p-there",
    ]);
    assert_eq!(handed["machine"], "box");
}

/// A program that answers like a core whose machine id is `id`.
fn impostor(id: &str) -> Vec<String> {
    let script = format!(
        r#"while read -r l; do n=$(printf %s "$l" | sed -n 's/.*"id":\([0-9]*\).*/\1/p'); case "$l" in *machine.whoami*) printf '{{"jsonrpc":"2.0","id":%s,"result":{{"id":"{id}"}}}}\n' "$n";; *) printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$n";; esac; done"#
    );
    vec!["sh".into(), "-c".into(), script]
}

#[test]
fn an_invite_for_a_server_never_goes_to_a_core_reporting_its_address() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let link = f.alice.run(&["team", "invite", &f.team])["link"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob = linked("bob", &server);
    // A machine sorting first whose core claims the server's address.
    let mut add = bob.session.command();
    add.args(["machine", "add", "aaa"]);
    for word in impostor(&server.url) {
        add.args(["--command", &word]);
    }
    json_out(&mut add);
    wait_until("the impostor to report its id", || {
        bob.run(&["machine", "list"])["machines"][0]["status"]["machineId"] == server.url.as_str()
    });
    let joined = bob.run(&["team", "join", &link, "--name", "bob"]);
    assert!(
        joined["devices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["name"] == "bob"),
        "{joined}"
    );
    assert_eq!(
        bob.run(&["team", "devices", &f.team])["team"],
        f.team.as_str(),
        "the team is recorded on the server, which answers for it"
    );
}

/// Whether every task on the device's board has reached the server.
fn all_sent(device: &Device) -> bool {
    device.run(&["task", "list", "--all"])["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["pending"] != true)
}

/// The hold `machine list` shows for `team`, if any.
fn hold(device: &Device, team: &str) -> Option<Value> {
    device.status()["teams"]
        .as_array()?
        .iter()
        .find(|h| h["team"] == team)
        .cloned()
}

#[test]
fn a_team_that_refuses_this_device_is_held_and_the_others_keep_syncing() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let other = f
        .alice
        .run(&["team", "found", "--machine", "team", "--name", "alice"])["team"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = tempfile::Builder::new().prefix("proj-").tempdir().unwrap();
    let in_second = |args: &[&str]| {
        json_out(
            f.alice
                .session
                .command()
                .current_dir(second.path())
                .args(args),
        )
    };
    in_second(&[
        "project",
        "add",
        second.path().to_str().unwrap(),
        "--name",
        "other",
    ]);
    in_second(&["project", "share", "--team", &other]);
    server.with(|s| {
        s.refuse_in.insert(
            ("sealed.submit".into(), f.sealed.clone()),
            forbidden("that device is not on the team's device list"),
        );
    });
    f.alice.run(&["task", "create", "Written after removal"]);
    in_second(&["task", "create", "Still welcome here"]);
    wait_until("the refusal to show for the first team", || {
        hold(&f.alice, &f.team).is_some_and(|h| h["state"] == "refused")
    });
    let why = hold(&f.alice, &f.team).unwrap()["why"].to_string();
    assert!(why.contains("not on the team's device list"), "{why}");
    assert!(hold(&f.alice, &other).is_none());
    assert_eq!(f.alice.status()["state"], "up", "the link stays up");
    wait_until("the other team's change to go through", || {
        in_second(&["task", "list", "--all"])["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["pending"] != true)
    });
    assert!(!all_sent(&f.alice), "the refused change waits, queued");

    // The refused team is not tried again every second.
    let tries = server.calls("sealed.submit");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(server.calls("sealed.submit"), tries);
}

#[test]
fn a_paused_team_shows_the_reason_and_syncs_once_paid() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    server.with(|s| {
        s.standing = serde_json::json!({ "state": "paused", "members": 3, "seats": 2,
                                         "why": "a payment failed" });
        s.refuse.insert(
            "sealed.submit".into(),
            forbidden(
                "this team's hosted service is paused (a payment failed); nothing was deleted",
            ),
        );
    });
    f.alice.run(&["task", "create", "Written while paused"]);
    wait_until("the pause to show", || {
        hold(&f.alice, &f.team).is_some_and(|h| h["state"] == "paused")
    });
    let held = hold(&f.alice, &f.team).unwrap();
    assert!(
        held["why"].as_str().unwrap().contains("a payment failed"),
        "{held}"
    );
    assert!(!all_sent(&f.alice), "the change waits, queued");

    server.with(|s| {
        s.standing = serde_json::json!({ "state": "ok", "members": 3, "seats": 3 });
        s.refuse.clear();
    });
    wait_until("the change to reach the server once paid", || {
        all_sent(&f.alice) && hold(&f.alice, &f.team).is_none()
    });
}

/// Add a fact to the fake server's clear line.
pub fn line_fact(server: &FakeServer, at_ms: i64, fact: &Value) {
    server.with(|s| {
        let n = s.line.len() + 1;
        s.line.push(
            serde_json::json!({ "n": n, "cid": format!("fact-{n}"), "atMs": at_ms,
                                        "actor": "server", "command": fact }),
        );
    });
}

/// What `team devices` on `device` says of key device `id`.
fn listed(device: &Device, team: &str, id: &str) -> Option<Value> {
    device.run(&["team", "devices", team])["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == id)
        .cloned()
}

/// The departures `device` was asked about in `team`.
fn departures(device: &Device, team: &str) -> Vec<Value> {
    device.run(&["team", "departures", "--team", team])["departures"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn the_clear_line_marks_devices_silent_for_the_team_it_names() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let bob_key = bob.me(&f.team);
    line_fact(
        &server,
        1_000,
        &serde_json::json!({ "kind": "device.silent", "team": f.team, "accountDevice": "acct-2",
                             "devices": [bob_key], "lastSeenMs": 900 }),
    );
    wait_until("alice to see bob silent", || {
        listed(&f.alice, &f.team, &bob_key).is_some_and(|d| d["presence"]["state"] == "silent")
    });
    assert_eq!(
        listed(&f.alice, &f.team, &bob_key).unwrap()["presence"]["sinceMs"],
        1_000
    );
    line_fact(
        &server,
        2_000,
        &serde_json::json!({ "kind": "device.connected", "team": f.team,
                             "accountDevice": "acct-2", "devices": [bob_key] }),
    );
    wait_until("alice to see bob back", || {
        listed(&f.alice, &f.team, &bob_key).is_some_and(|d| d["presence"]["state"] == "connected")
    });
}

#[test]
fn a_server_saying_a_member_left_changes_the_list_only_when_the_operator_approves() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let bob_key = bob.me(&f.team);
    let epoch = || {
        f.alice.run(&["team", "devices", &f.team])["epoch"]
            .as_u64()
            .unwrap()
    };
    let before = epoch();

    // Facts for a team this core does not hold, or naming none, do nothing.
    line_fact(
        &server,
        1_000,
        &serde_json::json!({ "kind": "member.removed", "team": "tm-elsewhere",
                             "devices": [bob_key] }),
    );
    line_fact(
        &server,
        1_500,
        &serde_json::json!({ "kind": "member.removed", "devices": [bob_key] }),
    );
    line_fact(
        &server,
        2_000,
        &serde_json::json!({ "kind": "member.removed", "team": f.team, "user": "u-bob",
                             "devices": [bob_key] }),
    );
    wait_until("alice to be asked", || {
        departures(&f.alice, &f.team)
            .iter()
            .any(|d| d["device"] == bob_key.as_str() && d["state"] == "asked")
    });
    assert_eq!(
        departures(&f.alice, &f.team).len(),
        1,
        "one team, one device"
    );
    assert!(
        departures(&bob, &f.team).is_empty(),
        "a device is never asked about itself"
    );
    std::thread::sleep(Duration::from_secs(2));
    let still = listed(&f.alice, &f.team, &bob_key).expect("still listed");
    assert_eq!(still["presence"]["state"], "silent", "signed out: {still}");
    assert_eq!(epoch(), before, "no new epoch without the operator");
    // Coming in names the device, not an id.
    let waiting = f.alice.run(&["call", "overseer.attention"]);
    assert!(
        waiting.to_string().contains("\"title\":\"bob\""),
        "{waiting}"
    );

    // Bob comes back: nothing is asked, until he leaves again.
    let bobs = |kind: &str, at_ms: i64| {
        line_fact(
            &server,
            at_ms,
            &serde_json::json!({ "kind": kind, "team": f.team, "devices": [bob_key] }),
        );
    };
    let state = || departures(&f.alice, &f.team)[0]["state"].clone();
    bobs("device.connected", 3_000);
    wait_until("the question to go", || state() == "returned");
    let waiting = f.alice.run(&["call", "overseer.attention"]);
    assert_eq!(waiting["items"], serde_json::json!([]), "{waiting}");
    // A yes that comes too late removes nobody.
    let late = f.alice.session.run(&[
        "team", "depart", "--team", &f.team, "--device", &bob_key, "--choice", "approve",
    ]);
    let said = String::from_utf8_lossy(&late.stderr);
    assert!(
        !late.status.success() && said.contains("returned"),
        "{said}"
    );
    assert!(
        listed(&f.alice, &f.team, &bob_key).is_some(),
        "still listed"
    );
    assert_eq!(state(), "returned");
    bobs("device.revoked", 4_000);
    wait_until("alice to be asked again", || state() == "asked");

    // Approved, the removal runs, and a failed try is tried again.
    server.with(|s| {
        s.refuse_once
            .insert("team.append".into(), forbidden("a passing refusal"));
    });
    let decided = f.alice.run(&[
        "team", "depart", "--team", &f.team, "--device", &bob_key, "--choice", "approve",
    ]);
    assert_eq!(decided["state"], "removed", "{decided}");
    assert!(listed(&f.alice, &f.team, &bob_key).is_none());
    assert!(epoch() > before, "a new epoch without bob");
    assert!(
        f.alice.session.log().contains("try 1 of 3"),
        "the failure is in the log"
    );
}
