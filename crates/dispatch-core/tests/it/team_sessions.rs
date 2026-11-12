//! Teammates sharing a project through a server see each other's sessions
//! and read each other's run logs; a record forged under another member's
//! machine is kept as the forger's and changes nothing of theirs. Runs use
//! the fake agent, never a real model.

use std::io::{BufRead, Write};

use keys::device::DeviceKeys;
use keys::seal::{Header, TeamKey, seal};
use serde_json::{Value, json};

use crate::fake_server::FakeServer;
use crate::runs::{FAKE, git};
use crate::server::{Device, join_bob, linked, wait_until};

struct Team {
    server: FakeServer,
    alice: Device,
    bob: Device,
    id: String,
    sealed: String,
}

/// Alice founds a team, shares a git project with a bare origin, and Bob
/// joins it.
fn team() -> Team {
    let server = FakeServer::start("tok-good");
    let alice = linked("alice", &server);
    let team = alice.run(&["team", "found", "--machine", "team", "--name", "alice"])["team"]
        .as_str()
        .unwrap()
        .to_owned();
    let dir = alice.folder.path();
    let origin = alice.session.home.path().join("origin.git");
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "one\n").unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "first"]);
    git(
        alice.session.home.path(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(dir, &["remote", "add", "origin", origin.to_str().unwrap()]);
    git(dir, &["push", "-q", "origin", "main"]);
    alice.run(&["project", "add", dir.to_str().unwrap(), "--name", "work"]);
    alice.run(&["task", "create", "Plan the launch"]);
    let sealed = alice.run(&["project", "share", "--team", &team])["home"]["project"]
        .as_str()
        .unwrap()
        .to_owned();
    let bob = join_bob(&server, &alice, &team, &sealed);
    Team {
        server,
        alice,
        bob,
        id: team,
        sealed,
    }
}

fn call(device: &Device, method: &str, params: &Value) -> Value {
    let out = device.session.run(&["call", method, &params.to_string()]);
    assert!(
        out.status.success(),
        "{method}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn refused(device: &Device, method: &str, params: &Value) -> String {
    let out = device.session.run(&["call", method, &params.to_string()]);
    assert!(!out.status.success(), "{method} should have been refused");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Alice starts a run of a new task with the fake agent and waits until it
/// is reviewed. Answers the run's id.
fn alice_runs(t: &Team) -> String {
    let task = call(
        &t.alice,
        "task.create",
        &json!({ "project": "work", "title": "Add a file", "writes": ["src/**"],
                 "body": "## Description\n\nDo the thing.\n" }),
    )["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let script = json!({
        "work": [
            { "say": "Adding the file." },
            { "write": "src/a.txt", "content": "hello\n" },
            { "commit": "Add a.txt" },
        ],
        "cost": 0.25,
        "turns": 3,
    });
    let file = t.alice.session.home.path().join("script.json");
    std::fs::write(&file, script.to_string()).unwrap();
    let run = call(
        &t.alice,
        "run.start",
        &json!({ "project": "work", "task": task, "agent": "claude", "program": FAKE,
                 "mode": "bypassPermissions", "env": { "DISPATCH_FAKE_SCRIPT": file } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_until("alice's run to be reviewed", || {
        call(&t.alice, "run.get", &json!({ "run": run }))["state"] == "ready"
    });
    run
}

fn machine_id(device: &Device) -> String {
    call(device, "machine.whoami", &json!({}))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Every session `device` lists, ended ones included.
fn sessions(device: &Device) -> Vec<Value> {
    call(device, "session.list", &json!({ "ended": true }))["sessions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// A run's log as `device` reads it with `run.log`.
fn run_log(device: &Device, run: &str) -> Vec<Value> {
    let (mut reader, mut writer) = device.session.operator_socket();
    let req = json!({ "jsonrpc": "2.0", "id": 2, "method": "run.log", "params": { "run": run } });
    writeln!(writer, "{req}").unwrap();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let msg: Value = serde_json::from_str(&line).unwrap();
        if msg["id"] == 2 {
            assert!(msg["error"].is_null(), "{msg}");
            return msg["result"]["entries"].as_array().cloned().unwrap();
        }
    }
}

#[test]
fn a_teammates_sessions_show_with_their_machine_and_cannot_be_acted_on() {
    let t = team();
    let run = alice_runs(&t);
    let alice_machine = machine_id(&t.alice);
    let alice_device = t.alice.me(&t.id);

    // Every session of alice's run shows on bob's core, with her machine,
    // and each one ended once the phase did.
    let local: Vec<String> = sessions(&t.alice)
        .iter()
        .filter(|s| s["machine"].is_null())
        .map(|s| s["id"].as_str().unwrap().to_owned())
        .collect();
    assert_ne!(local.len(), 0);
    wait_until("bob to see alice's run's sessions end", || {
        let theirs: Vec<Value> = sessions(&t.bob)
            .into_iter()
            .filter(|s| s["run"] == run.as_str())
            .collect();
        theirs.len() == local.len() && theirs.iter().all(|s| s["state"] == "ended")
    });
    let theirs: Vec<Value> = sessions(&t.bob)
        .into_iter()
        .filter(|s| s["run"] == run.as_str())
        .collect();
    for s in &theirs {
        assert_eq!(s["machine"], alice_machine.as_str(), "{s}");
        assert_eq!(s["device"], alice_device.as_str(), "{s}");
        assert!(s["cwd"].is_null() && s["terminal"].is_null(), "{s}");
        assert!(s["task"].is_string(), "{s}");
    }
    // Ended sessions are listed only when asked for.
    let live = call(&t.bob, "session.list", &json!({}));
    assert!(
        !live.to_string().contains(&run),
        "ended teammates' sessions are hidden by default: {live}"
    );

    // Bob's core will not act on one.
    let id = theirs[0]["id"].as_str().unwrap();
    let why = refused(
        &t.bob,
        "session.label",
        &json!({ "session": id, "label": "mine now" }),
    );
    assert!(why.contains("only its own core"), "{why}");
    let why = refused(&t.bob, "terminal.kill", &json!({ "terminal": id }));
    assert!(why.contains("only its own core"), "{why}");
}

fn key_files(device: &Device, team: &str) -> (DeviceKeys, TeamKey) {
    let keys = device.session.dir().join("keys");
    let me = DeviceKeys::from_secret(&std::fs::read_to_string(keys.join("device.key")).unwrap())
        .unwrap();
    let stored: Vec<Option<String>> = serde_json::from_str(
        &std::fs::read_to_string(keys.join(format!("team-{team}.json"))).unwrap(),
    )
    .unwrap();
    let raw = keys::unb64_array::<32>(stored[0].as_deref().unwrap()).unwrap();
    (me, TeamKey::from_bytes(raw))
}

/// Seal `command` as `device` and line it up at the server through its
/// own link, the way a modified core would.
fn submit_as(t: &Team, device: &Device, cid: &str, command: &Value) {
    let (me, key) = key_files(device, &t.id);
    let payload = json!({ "cid": cid, "actor": "human:bob", "rules": 1, "command": command });
    let header = Header {
        team: t.id.clone(),
        project: t.sealed.clone(),
        device: me.id(),
        epoch: 0,
        outer: key.outer_id(cid),
    };
    let sealed = seal(&key, header, payload.to_string().as_bytes(), &me).unwrap();
    call(
        device,
        "machine.call",
        &json!({ "machine": "team", "method": "sealed.submit",
                 "params": { "project": t.sealed, "sealed": sealed } }),
    );
}

#[test]
fn a_record_forged_under_another_members_machine_is_kept_as_the_forgers() {
    let t = team();
    let alice_machine = machine_id(&t.alice);
    let alice_device = t.alice.me(&t.id);
    let bob_device = t.bob.me(&t.id);

    // Before alice publishes anything, bob claims her machine, naming her
    // device too, with the id her first run's terminal will have.
    let forged = json!({ "type": "session", "device": alice_device,
        "record": { "machine": alice_machine, "session": "t1", "kind": "terminal",
                    "label": "forged", "state": "blocked", "startedMs": 1 } });
    submit_as(&t, &t.bob, "c-forged", &forged);
    wait_until("alice to apply the forged record", || {
        sessions(&t.alice).iter().any(|s| s["label"] == "forged")
    });
    let shown: Vec<Value> = sessions(&t.alice)
        .into_iter()
        .filter(|s| s["label"] == "forged")
        .collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0]["device"], bob_device.as_str(), "kept as bob's");
    assert_eq!(
        shown[0]["machine"],
        alice_machine.as_str(),
        "shown as he said"
    );

    // Alice's own sessions are hers on bob's core, untouched by it.
    let run = alice_runs(&t);
    wait_until("bob to see alice's run's sessions", || {
        sessions(&t.bob).iter().any(|s| s["run"] == run.as_str())
    });
    for s in sessions(&t.bob) {
        assert_ne!(
            s["label"], "forged",
            "bob's own record is not his teammate's: {s}"
        );
        assert_eq!(s["device"], alice_device.as_str(), "{s}");
        assert_ne!(s["state"], "blocked", "{s}");
    }
}

#[test]
fn a_teammate_reads_a_runs_log_from_the_start_and_the_server_holds_no_plaintext() {
    let t = team();
    let run = alice_runs(&t);
    let theirs = run_log(&t.alice, &run);
    assert!(theirs.len() > 3, "{theirs:?}");
    wait_until("bob to read alice's whole log", || {
        run_log(&t.bob, &run).len() == theirs.len()
    });
    let read = run_log(&t.bob, &run);
    assert_eq!(read, theirs, "the same entries, from the first");
    assert_eq!(read[0]["n"], 1);
    let text = read.iter().map(Value::to_string).collect::<String>();
    assert!(text.contains("Adding the file."), "{text}");

    // The server holds sealed chunks for the run, under the team, and none
    // of their text.
    let stored = t
        .server
        .with(|s| s.runlogs.get(&run).cloned().unwrap_or_default());
    assert_ne!(stored.len(), 0);
    for chunk in &stored {
        assert_eq!(chunk["sealed"]["header"]["team"], t.id.as_str());
        assert_eq!(chunk["sealed"]["header"]["project"], run.as_str());
        let raw = chunk.to_string();
        for plain in ["Adding the file", "a.txt", "assistant", "Add a file"] {
            assert!(!raw.contains(plain), "{plain} in {raw}");
        }
    }
}

#[test]
fn a_run_claimed_by_two_devices_is_read_from_neither() {
    let t = team();
    let run = alice_runs(&t);
    wait_until("bob to read alice's log", || {
        !run_log(&t.bob, &run).is_empty()
    });

    // Bob publishes a session naming alice's run under his own device: who
    // owns the run is now in doubt, so no chunk of it is trusted.
    let claim = json!({ "type": "session", "device": t.bob.me(&t.id),
        "record": { "machine": machine_id(&t.bob), "session": "t9", "kind": "agent",
                    "run": run, "state": "working", "startedMs": 1 } });
    submit_as(&t, &t.bob, "c-claim", &claim);
    wait_until("bob's core to read the run from nobody", || {
        run_log(&t.bob, &run).is_empty()
    });
}
