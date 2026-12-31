//! How a link keeps up with its team's device list: the whole list once per
//! connection, then "I have this one" on every sync, so a removal is seen on
//! the next sync and an idle link moves almost nothing.

use serde_json::{Value, json};

use crate::fake_server::FakeServer;
use crate::server::{Device, Founded, found_and_share, join_bob, wait_until};

/// How many devices `device` last verified on its team's list. Answered from
/// what it keeps, so it asks the server nothing.
fn kept(device: &Device) -> usize {
    device.run(&["team", "members"])["teams"][0]["devices"]
        .as_array()
        .unwrap()
        .len()
}

/// The asks since `from`, once there are `more` of them.
fn asks(server: &FakeServer, from: usize, more: usize) -> Vec<(u32, Option<String>)> {
    wait_until("more device list polls", || {
        server.with(|s| s.rosters.len()) >= from + more
    });
    server.with(|s| s.rosters[from..].to_vec())
}

fn remove(f: &Founded, device: &str) {
    f.alice
        .run(&["team", "remove", "--team", &f.team, "--device", device]);
}

#[test]
fn an_idle_link_says_which_list_it_has_and_sees_a_removal_on_its_next_sync() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let carol = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let carol_key = carol.me(&f.team);
    wait_until("bob to keep all three", || kept(&bob) == 3);
    drop(carol);

    // A sync says hello again for each entry that comes late, such as Carol's
    // last ones, so let both who are left finish theirs before counting.
    let from = server.with(|s| s.rosters.len());
    asks(&server, from, 4);

    // Idle: every sync still asks, and says what it has.
    let from = server.with(|s| s.rosters.len());
    let hellos = server.calls("sealed.hello");
    let idle = asks(&server, from, 6);
    assert!(idle.iter().all(|(_, have)| have.is_some()), "{idle:?}");
    let hellos = server.calls("sealed.hello") - hellos;
    let asked = server.with(|s| s.rosters.len() - from);
    assert!(
        asked + 2 >= hellos as usize,
        "one ask per sync: {asked}, {hellos}"
    );

    // Alice removes Carol and writes on at once, under the new epoch's key,
    // while Bob keeps polling: he drops her and reads on.
    remove(&f, &carol_key);
    f.alice.run(&["task", "create", "After carol left"]);
    wait_until("bob to drop carol", || kept(&bob) == 2);
    wait_until("bob to read on", || bob.titles().len() == 2);
}

#[test]
fn an_older_server_is_asked_the_old_way_after_refusing_once() {
    let server = FakeServer::start("tok-good");
    server.with(|s| s.old_roster = true);
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let bob_key = bob.me(&f.team);
    f.alice.run(&["task", "create", "Still in step"]);
    wait_until("bob to read on", || bob.titles().len() == 2);
    let from = server.with(|s| s.rosters.len());
    asks(&server, from, 6);
    let all = server.with(|s| s.rosters.clone());
    for link in all.iter().map(|(link, _)| link) {
        let refused = all.iter().filter(|(l, h)| l == link && h.is_some()).count();
        assert!(refused <= 1, "link {link} was refused {refused} times");
    }
    remove(&f, &bob_key);
    wait_until("alice to drop bob", || kept(&f.alice) == 1);
}

#[test]
fn a_link_dropped_while_asking_starts_over_with_the_whole_list() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let bob_key = bob.me(&f.team);
    drop(bob);
    let from = server.with(|s| s.rosters.len());
    assert!(asks(&server, from, 2).iter().all(|(_, h)| h.is_some()));

    let links = server.drop_links();
    wait_until("a poll on the new link", || {
        server.with(|s| s.rosters.iter().any(|(l, _)| *l > links))
    });
    let first = server.with(|s| s.rosters.iter().find(|(l, _)| *l > links).cloned());
    assert_eq!(first.unwrap().1, None, "nothing is held over from the old");
    remove(&f, &bob_key);
    wait_until("alice to drop bob", || kept(&f.alice) == 1);
}

#[test]
fn a_server_lying_that_nothing_changed_is_believed_no_longer_than_its_link() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let carol = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let carol_key = carol.me(&f.team);
    wait_until("bob to keep all three", || kept(&bob) == 3);
    drop(carol);

    // The lie leaves Bob with the last list he verified, as sending him that
    // list again would. It gives him no other one.
    server.with(|s| s.always_same = true);
    remove(&f, &carol_key);
    let from = server.with(|s| s.rosters.len());
    asks(&server, from, 6);
    assert_eq!(kept(&bob), 3);

    // On a new link Bob has no list to be told is unchanged. The server has
    // to send one, and can only go on hiding the removal with an old one.
    server.drop_links();
    wait_until("bob to drop carol", || kept(&bob) == 2);
}

#[test]
fn a_blind_home_answers_a_core_that_has_the_list_with_its_head_alone() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let ask = |have: Option<&str>| -> Value {
        let mut params = json!({ "team": f.team });
        if let Some(have) = have {
            params["have"] = have.into();
        }
        server.host_call("team.roster", &params)
    };
    let head = |answer: &Value| {
        let chain: Vec<keys::roster::Stored> =
            serde_json::from_value(answer["entries"].clone()).unwrap();
        keys::roster::verify(&chain).unwrap().head
    };
    let whole = ask(None);
    let old = head(&whole);
    assert_eq!(ask(Some(&old)), json!({ "value": old }));
    assert_eq!(ask(Some("nonsense")), whole);

    let bob = join_bob(&server, &f.alice, &f.team, &f.sealed);
    let bob_key = bob.me(&f.team);
    let joined = ask(Some(&old));
    assert_eq!(joined, ask(None), "whole once it changed");
    let old = head(&joined);
    remove(&f, &bob_key);
    let removed = ask(Some(&old));
    assert_eq!(removed["entries"].as_array().unwrap().len(), 3, "{removed}");
}
