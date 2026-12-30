//! A person's invite and the computer that joins with it: it is theirs
//! whatever its user name, and goes when they do.

use crate::fake_server::FakeServer;
use crate::server::{Device, Founded, found_and_share, linked, wait_until};

/// Dana's computer, joined with the link Alice's invite of them gave.
fn dana(server: &FakeServer, f: &Founded) -> Device {
    // Alice is the project's owner, by the user name both computers have.
    let user = std::env::var("USER").unwrap_or_else(|_| "operator".into());
    let me = format!("human:{user}");
    f.alice
        .run(&["person", "invite", "alice", "--aliases", &me]);
    f.alice.run(&["person", "set", "alice", "--role", "owner"]);
    let link = f.alice.run(&["person", "invite", "dana"])["link"]
        .as_str()
        .unwrap()
        .to_owned();
    let dana = linked("dana", server);
    dana.run(&["team", "join", &link, "--name", "danas-laptop"]);
    let path = dana.folder.path().to_str().unwrap().to_owned();
    #[rustfmt::skip]
    dana.run(&["project", "link", "--machine", "team", "--project", &f.sealed,
               "--path", &path, "--team", &f.team]);
    dana
}

#[test]
fn the_computer_that_joins_with_a_persons_invite_is_theirs_until_they_are_removed() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let dana = dana(&server, &f);
    let key = dana.me(&f.team);

    wait_until("dana's computer to be known as theirs", || {
        dana.run(&["person", "me"])["person"]["handle"] == "dana"
    });
    assert_eq!(
        f.alice.run(&["person", "me"])["person"]["handle"],
        "alice",
        "the user name both have is still Alice's on Alice's computer"
    );
    f.alice
        .run(&["task", "create", "For Dana", "--assignee", "@dana"]);
    wait_until("dana to be told of their task", || {
        dana.run(&["notification", "list"])["unread"] == 1
    });

    let removed = f.alice.run(&["person", "remove", "dana"]);
    assert_eq!(removed["devices"][0]["device"], key.as_str(), "{removed}");
    assert_eq!(removed["devices"][0]["removed"], true, "{removed}");
    let left = f.alice.run(&["team", "devices", &f.team]);
    assert_eq!(left["devices"].as_array().unwrap().len(), 1, "{left}");
}

#[test]
fn someone_removed_right_after_joining_leaves_the_team_too() {
    let server = FakeServer::start("tok-good");
    let f = found_and_share(&server);
    let dana = dana(&server, &f);
    let key = dana.me(&f.team);
    let removed = f.alice.run(&["person", "remove", "dana"]);
    assert_eq!(removed["devices"][0]["device"], key.as_str(), "{removed}");
    assert_eq!(removed["devices"][0]["removed"], true, "{removed}");
}
