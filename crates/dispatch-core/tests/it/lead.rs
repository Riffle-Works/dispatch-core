//! Phase 12 steps 8 and 9 on the core's side: a server names a team's lead
//! in its clear line; the named core, when willing, writes itself in as
//! lead in the team's sealed projects, and a later naming hands over.

use std::time::Duration;

use serde_json::{Value, json};

use crate::fake_server::FakeServer;
use crate::server::{Device, Founded, found_and_share, join_bob, line_fact, wait_until};

/// What `overseer.leads` says of the project shared with the team.
fn shared(device: &Device, team: &str) -> Value {
    device.run(&["call", "overseer.leads"])["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["team"] == team)
        .cloned()
        .unwrap()
}

/// The core that leads the team's project on `device`'s board.
fn lead(device: &Device, team: &str) -> Value {
    shared(device, team)["lead"]["core"].clone()
}

fn machine_id(device: &Device) -> String {
    device.run(&["call", "machine.whoami"])["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn name(server: &FakeServer, at_ms: i64, team: &str, device: Option<&str>, previous: Option<&str>) {
    line_fact(
        server,
        at_ms,
        &json!({ "kind": "lead.named", "team": team, "device": device, "previous": previous }),
    );
}

#[test]
fn a_named_core_leads_and_a_new_naming_hands_over_from_it() {
    let server = FakeServer::start("tok-good");
    let Founded {
        alice,
        team,
        sealed,
        ..
    } = found_and_share(&server);
    let bob = join_bob(&server, &alice, &team, &sealed);
    wait_until("both cores to say they are willing", || {
        server.with(|s| {
            s.willing
                .iter()
                .filter(|w| **w == (team.clone(), true))
                .count()
        }) >= 2
    });
    let (alice_key, bob_key) = (alice.me(&team), bob.me(&team));
    let (alice_id, bob_id) = (machine_id(&alice), machine_id(&bob));

    name(&server, 1_000, &team, Some(&alice_key), None);
    wait_until("both boards to show alice leading", || {
        lead(&alice, &team) == alice_id.as_str() && lead(&bob, &team) == alice_id.as_str()
    });
    assert_eq!(shared(&alice, &team)["named"]["me"], true);
    let bobs = shared(&bob, &team);
    assert_eq!(bobs["named"]["device"], alice_key.as_str());
    assert_eq!(bobs["named"]["me"], false, "bob only records the naming");

    // A task claimed by someone gone, for the old lead to try to requeue.
    let task = alice.run(&["task", "create", "Stuck work", "--status", "ready"])["task"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    alice.run(&["task", "claim", &task, "--holder", "ghost"]);
    wait_until("bob to see the claim", || {
        bob.titles().contains(&"Stuck work".to_owned())
    });

    // Alice goes quiet; the server names bob, who replaces her in the line
    // (compare-and-set with `previous` = alice, or it would be refused).
    name(&server, 2_000, &team, Some(&bob_key), Some(&alice_key));
    wait_until("both boards to show bob leading", || {
        lead(&alice, &team) == bob_id.as_str() && lead(&bob, &team) == bob_id.as_str()
    });

    // The old lead acting for everyone is refused by the rules.
    let acted = alice.run(&[
        "call",
        "overseer.act",
        &json!({ "kind": "requeue", "project": "work", "task": task }).to_string(),
    ]);
    assert_eq!(acted["state"], "failed", "{acted}");
    assert!(
        acted["outcome"]
            .as_str()
            .is_some_and(|o| o.contains(&format!("core `{bob_id}` leads this project"))),
        "{acted}"
    );
}

#[test]
fn a_core_not_named_or_unwilling_writes_no_lead() {
    let server = FakeServer::start("tok-good");
    let Founded {
        alice,
        team,
        sealed,
        ..
    } = found_and_share(&server);
    let bob = join_bob(&server, &alice, &team, &sealed);
    bob.run(&["call", "overseer.willing", r#"{"willing":false}"#]);
    wait_until("bob to tell the server he is unwilling", || {
        server.with(|s| s.willing.contains(&(team.clone(), false)))
    });
    let (alice_key, bob_key) = (alice.me(&team), bob.me(&team));

    // A naming for a team neither holds, then one naming unwilling bob.
    name(&server, 1_000, "tm-elsewhere", Some(&alice_key), None);
    name(&server, 2_000, &team, Some(&bob_key), None);
    wait_until("both cores to record the naming", || {
        [&alice, &bob]
            .iter()
            .all(|d| shared(d, &team)["named"]["device"] == bob_key.as_str())
    });
    std::thread::sleep(Duration::from_secs(3));
    assert!(lead(&alice, &team).is_null(), "alice was not named");
    assert!(lead(&bob, &team).is_null(), "bob is unwilling");

    // Named, alice leads: the quiet above was not for want of trying.
    name(&server, 3_000, &team, Some(&alice_key), None);
    let alice_id = machine_id(&alice);
    wait_until("alice to lead", || lead(&bob, &team) == alice_id.as_str());
}
