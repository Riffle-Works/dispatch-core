//! Linking to a Dispatch server: a WebSocket signed in with the device
//! token `server login` keeps, carrying the same messages a program's pipe
//! does. The server here is `fake_server`: a relay to a hosting core's blind
//! home that adds what only a server answers.

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::common::Session;
use crate::fake_server::FakeServer;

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
        std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = server.url.trim_start_matches("http://").replace(':', "_");
        let file = keys.join(format!("server-{host}.token"));
        std::fs::write(&file, token).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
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

/// Alice founds a team on the server and shares a project with one task;
/// returns her device, the team and the sealed project.
pub fn found_and_share(server: &FakeServer) -> (Device, String, String) {
    let alice = linked("alice", server);
    let team = alice.run(&["team", "found", "--machine", "team", "--name", "alice"])["team"]
        .as_str()
        .unwrap()
        .to_owned();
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
    (alice, team, sealed)
}

/// Bob joins with an invite link Alice makes and links the project.
pub fn join_bob(server: &FakeServer, alice: &Device, team: &str, sealed: &str) -> Device {
    let link = alice.run(&["team", "invite", team])["link"]
        .as_str()
        .unwrap()
        .to_owned();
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
    let (alice, team, sealed) = found_and_share(&server);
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
